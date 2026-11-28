use anyhow::{anyhow, Context, Result};
use evdev::raw_stream::RawDevice;
use evdev::{AbsoluteAxisCode, EventSummary, InputEvent, KeyCode, PropType, SynchronizationCode};
use skyward_config::Write;
use skyward_sys::sleep::Wakeful;
use skyward_ui::app::{Key, Touch};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;

pub enum Event {
    /// A touch and when the panel reported it, on [`monotonic_ms`]'s clock.
    Touch(Touch, u64),
    /// A button going down, or coming back up.
    Key(Key, bool),
}

/// Milliseconds on the monotonic clock, which the touch panel stamps its
/// events with.
pub fn monotonic_ms() -> u64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    assert_eq!(rc, 0, "read the monotonic clock");
    ts.tv_sec as u64 * 1000 + ts.tv_nsec as u64 / 1_000_000
}

fn set_nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

const KEYS: [KeyCode; 4] = [KeyCode::KEY_POWER, KeyCode::KEY_VOLUMEUP, KeyCode::KEY_VOLUMEDOWN, KeyCode::KEY_BACK];

fn key_of(code: KeyCode) -> Option<Key> {
    match code {
        KeyCode::KEY_POWER => Some(Key::Power),
        KeyCode::KEY_VOLUMEUP => Some(Key::VolumeUp),
        KeyCode::KEY_VOLUMEDOWN => Some(Key::VolumeDown),
        KeyCode::KEY_BACK => Some(Key::Back),
        _ => None,
    }
}

/// A device read failed because it was unplugged.
fn gone(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENODEV)
}

/// Every slot's value of a multitouch axis. The kernel keeps multitouch values
/// per slot, apart from the axis state the ABS queries return, and hands
/// them out through EVIOCGMTSLOTS: the axis code, then one value per slot.
fn slot_values(dev: &RawDevice, axis: AbsoluteAxisCode, slots: usize) -> io::Result<Vec<i32>> {
    let mut buf = vec![0i32; 1 + slots];
    buf[0] = i32::from(axis.0);
    // _IOC(_IOC_READ, 'E', 0x0a, size)
    let request = (2u32 << 30) | (((buf.len() * 4) as u32) << 16) | (u32::from(b'E') << 8) | 0x0a;
    if unsafe { libc::ioctl(dev.as_raw_fd(), request as _, buf.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buf.split_off(1))
}

#[derive(Clone, Copy, Default)]
struct SlotState {
    down: bool,
    raw: (i32, i32),
    moved: bool,
    seq: u64,
}

/// Projects multitouch protocol B slots onto Skyward's single-pointer
/// [`Touch`] stream. Keeps following the active slot until it lifts, then
/// promotes the oldest remaining held slot so rapid typing and two-finger
/// rollover do not drop taps on non-zero slots.
struct TouchTracker {
    x_range: (i32, i32),
    y_range: (i32, i32),
    slots: Vec<SlotState>,
    slot: usize,
    active: Option<usize>,
    next_seq: u64,
}

impl TouchTracker {
    fn new(x_range: (i32, i32), y_range: (i32, i32), slot_count: usize) -> Self {
        TouchTracker {
            x_range,
            y_range,
            slots: vec![SlotState::default(); slot_count.max(1)],
            slot: 0,
            active: None,
            next_seq: 0,
        }
    }

    fn scale(&self, raw: (i32, i32), w: f32, h: f32) -> (f32, f32) {
        let span = |r: (i32, i32)| (r.1 - r.0).max(1) as f32;
        ((raw.0 - self.x_range.0) as f32 / span(self.x_range) * w, (raw.1 - self.y_range.0) as f32 / span(self.y_range) * h)
    }

    fn set_slot(&mut self, slot: i32) {
        self.slot = usize::try_from(slot).unwrap_or(self.slots.len());
    }

    fn set_tracking_id(&mut self, id: i32) {
        if let Some(st) = self.slots.get_mut(self.slot) {
            let down = id >= 0;
            if down && !st.down {
                st.seq = self.next_seq;
                self.next_seq += 1;
            }
            st.down = down;
        }
    }

    fn set_x(&mut self, x: i32) {
        if let Some(st) = self.slots.get_mut(self.slot) {
            st.raw.0 = x;
            st.moved = true;
        }
    }

    fn set_y(&mut self, y: i32) {
        if let Some(st) = self.slots.get_mut(self.slot) {
            st.raw.1 = y;
            st.moved = true;
        }
    }

    fn apply_resync(&mut self, cur_slot: i32, ids: &[i32], xs: &[i32], ys: &[i32]) {
        self.set_slot(cur_slot);
        let n = self.slots.len().min(ids.len()).min(xs.len()).min(ys.len());
        for i in 0..n {
            let down = ids[i] >= 0;
            let st = &mut self.slots[i];
            if down && !st.down {
                st.seq = self.next_seq;
                self.next_seq += 1;
            }
            st.down = down;
            st.raw = (xs[i], ys[i]);
            st.moved = true;
        }
    }

    fn commit(&mut self, w: f32, h: f32, at: u64, out: &mut Vec<Event>) {
        if let Some(s) = self.active {
            if !self.slots[s].down {
                out.push(Event::Touch(Touch::Up, at));
                self.active = None;
            } else if self.slots[s].moved {
                let (x, y) = self.scale(self.slots[s].raw, w, h);
                out.push(Event::Touch(Touch::Move(x, y), at));
                self.slots[s].moved = false;
            }
        }
        if self.active.is_none()
            && let Some((s, _)) = self.slots.iter().enumerate().filter(|(_, st)| st.down).min_by_key(|(_, st)| st.seq)
        {
            self.active = Some(s);
            let (x, y) = self.scale(self.slots[s].raw, w, h);
            self.slots[s].moved = false;
            out.push(Event::Touch(Touch::Down(x, y), at));
        }
    }
}

/// The direct-touch panel (multitouch protocol B across all reported slots).
struct Panel {
    dev: RawDevice,
    path: PathBuf,
    tracker: TouchTracker,
    /// The kernel dropped events that were not read in time; what arrives
    /// up to the next report is incomplete.
    dropped: bool,
}

impl Panel {
    fn new(path: PathBuf, dev: RawDevice) -> Result<Self> {
        let mut x_range = None;
        let mut y_range = None;
        let mut slots = 1usize;
        for (axis, info) in dev.get_absinfo().context("read touch axis ranges")? {
            match axis {
                AbsoluteAxisCode::ABS_MT_POSITION_X => x_range = Some((info.minimum(), info.maximum())),
                AbsoluteAxisCode::ABS_MT_POSITION_Y => y_range = Some((info.minimum(), info.maximum())),
                AbsoluteAxisCode::ABS_MT_SLOT => slots = info.maximum().max(0) as usize + 1,
                _ => {}
            }
        }
        let x_range = x_range.ok_or_else(|| anyhow!("touch panel reports no X range"))?;
        let y_range = y_range.ok_or_else(|| anyhow!("touch panel reports no Y range"))?;
        // Stamp events with the clock the UI keeps time by: how fast a
        // finger moved when it lifted is measured from these stamps.
        // EVIOCSCLOCKID: _IOW('E', 0xa0, int)
        let request = (1u32 << 30) | (4u32 << 16) | (u32::from(b'E') << 8) | 0xa0;
        let clock: libc::c_int = libc::CLOCK_MONOTONIC;
        if unsafe { libc::ioctl(dev.as_raw_fd(), request as _, &clock) } < 0 {
            return Err(io::Error::last_os_error()).context("stamp touch events with the monotonic clock");
        }
        set_nonblocking(dev.as_raw_fd()).context("make touch non-blocking")?;
        let mut panel = Panel { dev, path, tracker: TouchTracker::new(x_range, y_range, slots), dropped: false };
        // The kernel drops a position equal to the one a slot already holds,
        // so a touch landing where the last one lifted carries no position;
        // start from what the panel holds now.
        panel.resync().context("read the touch state")?;
        eprintln!(
            "touch {:?}: x {:?} y {:?}, {} slots, slot 0 at {:?}",
            panel.dev.name().unwrap_or("?"),
            x_range,
            y_range,
            panel.tracker.slots.len(),
            panel.tracker.slots[0].raw
        );
        Ok(panel)
    }

    /// Read the current slot and every slot's finger state back from the panel.
    fn resync(&mut self) -> io::Result<()> {
        let cur_slot = self.dev.get_abs_state()?[usize::from(AbsoluteAxisCode::ABS_MT_SLOT.0)].value;
        let n = self.tracker.slots.len();
        let ids = slot_values(&self.dev, AbsoluteAxisCode::ABS_MT_TRACKING_ID, n)?;
        let xs = slot_values(&self.dev, AbsoluteAxisCode::ABS_MT_POSITION_X, n)?;
        let ys = slot_values(&self.dev, AbsoluteAxisCode::ABS_MT_POSITION_Y, n)?;
        self.tracker.apply_resync(cur_slot, &ids, &xs, &ys);
        Ok(())
    }

    fn read(&mut self, w: f32, h: f32, out: &mut Vec<Event>) -> io::Result<()> {
        let events: Vec<InputEvent> = match self.dev.fetch_events() {
            Ok(events) => events.collect(),
            Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
            Err(e) => return Err(e),
        };
        for e in events {
            match e.destructure() {
                // Skip to the next report and read the state back there.
                EventSummary::Synchronization(_, SynchronizationCode::SYN_DROPPED, _) => self.dropped = true,
                EventSummary::Synchronization(_, SynchronizationCode::SYN_REPORT, _) => {
                    if std::mem::take(&mut self.dropped) {
                        self.resync()?;
                    }
                    let time = e.as_ref().time;
                    let at = time.tv_sec as u64 * 1000 + time.tv_usec as u64 / 1000;
                    self.tracker.commit(w, h, at, out);
                }
                _ if self.dropped => {}
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_MT_SLOT, v) => self.tracker.set_slot(v),
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_MT_TRACKING_ID, v) => self.tracker.set_tracking_id(v),
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_MT_POSITION_X, v) => self.tracker.set_x(v),
                EventSummary::AbsoluteAxis(_, AbsoluteAxisCode::ABS_MT_POSITION_Y, v) => self.tracker.set_y(v),
                _ => {}
            }
        }
        Ok(())
    }
}

/// The touchscreen and the hardware buttons. /dev/input is watched, so a
/// device that shows up later, such as a touch panel whose driver module
/// loads after the UI starts, is picked up when it appears.
pub struct Inputs {
    watch: OwnedFd,
    /// The watch and every device taken in: a touch or a key press keeps
    /// the phone awake until it is read.
    wakeful: Wakeful,
    panel: Option<Panel>,
    buttons: Vec<(PathBuf, RawDevice)>,
    seen: HashSet<PathBuf>,
    /// What the touchscreen is told each time its panel is taken in.
    touch_writes: Vec<Write>,
    w: f32,
    h: f32,
}

impl Inputs {
    pub fn open(w: u32, h: u32, touch_writes: Vec<Write>) -> Result<Self> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error()).context("create inotify instance");
        }
        let watch = unsafe { OwnedFd::from_raw_fd(fd) };
        let dir = CString::new("/dev/input")?;
        // IN_ATTRIB too: ueventd sets a node's owner and mode right after
        // creating it, and the node may only open once that is done.
        if unsafe { libc::inotify_add_watch(fd, dir.as_ptr(), libc::IN_CREATE | libc::IN_ATTRIB) } < 0 {
            return Err(io::Error::last_os_error()).context("watch /dev/input");
        }
        let wakeful = Wakeful::new()?;
        wakeful.add(fd)?;
        let mut inputs = Inputs {
            watch,
            wakeful,
            panel: None,
            buttons: Vec::new(),
            seen: HashSet::new(),
            touch_writes,
            w: w as f32,
            h: h as f32,
        };
        inputs.scan()?;
        if inputs.panel.is_none() {
            eprintln!("no touch panel yet; waiting for one to appear under /dev/input");
        }
        Ok(inputs)
    }

    /// Take in the devices under /dev/input not seen before: the first
    /// direct multitouch device as the panel, and every device with a
    /// power, volume or back key as buttons. A panel taken in is told what
    /// the device description writes to the touchscreen.
    fn scan(&mut self) -> Result<()> {
        for (path, dev) in evdev::raw_stream::enumerate() {
            if !self.seen.insert(path.clone()) {
                continue;
            }
            let direct = dev.properties().contains(PropType::DIRECT);
            let mt = dev
                .supported_absolute_axes()
                .is_some_and(|a| a.contains(AbsoluteAxisCode::ABS_MT_POSITION_X) && a.contains(AbsoluteAxisCode::ABS_MT_POSITION_Y));
            let keys = dev.supported_keys().is_some_and(|k| KEYS.iter().any(|c| k.contains(*c)));
            eprintln!("input {}: {:?} direct={direct} multitouch={mt} keys={keys}", path.display(), dev.name().unwrap_or("?"));
            if direct && mt && self.panel.is_none() {
                self.wakeful.add(dev.as_raw_fd())?;
                self.panel = Some(Panel::new(path, dev)?);
                for w in &self.touch_writes {
                    fs::write(&w.path, &w.value).with_context(|| format!("write {} to {}", w.value, w.path))?;
                    skyward_sys::kmsg(&format!("wrote {} to {} for the touchscreen", w.value, w.path))?;
                }
            } else if keys {
                set_nonblocking(dev.as_raw_fd()).context("make buttons non-blocking")?;
                self.wakeful.add(dev.as_raw_fd())?;
                self.buttons.push((path, dev));
            }
        }
        Ok(())
    }

    /// Empty the watch's queue; true when /dev/input changed.
    fn changed(&self) -> Result<bool> {
        let mut buf = [0u8; 4096];
        let mut any = false;
        loop {
            let n = unsafe { libc::read(self.watch.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                any = true;
                continue;
            }
            let err = io::Error::last_os_error();
            match err.kind() {
                ErrorKind::WouldBlock => return Ok(any),
                ErrorKind::Interrupted => continue,
                _ => return Err(err).context("read /dev/input changes"),
            }
        }
    }

    /// Whether a touch panel has come up.
    pub fn has_panel(&self) -> bool {
        self.panel.is_some()
    }

    /// Readable while a device has something queued, or /dev/input changed.
    pub fn fd(&self) -> RawFd {
        self.wakeful.fd()
    }

    /// Everything the devices have queued, as touches and key presses.
    pub fn read(&mut self) -> Result<Vec<Event>> {
        if self.changed()? {
            self.scan()?;
        }
        let mut out = Vec::new();
        if let Some(panel) = &mut self.panel {
            match panel.read(self.w, self.h, &mut out) {
                Ok(()) => {}
                Err(e) if gone(&e) => {
                    eprintln!("input {}: removed", panel.path.display());
                    self.seen.remove(&panel.path);
                    self.panel = None;
                }
                Err(e) => return Err(e).context("read touch events"),
            }
        }
        let mut removed = Vec::new();
        for (i, (path, b)) in self.buttons.iter_mut().enumerate() {
            match b.fetch_events() {
                Ok(events) => {
                    // The kernel's own repeats of a key held are left out;
                    // the UI times its own.
                    for e in events {
                        if let EventSummary::Key(_, code, value @ (0 | 1)) = e.destructure()
                            && let Some(k) = key_of(code)
                        {
                            out.push(Event::Key(k, value == 1));
                        }
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) if gone(&e) => {
                    eprintln!("input {}: removed", path.display());
                    removed.push(i);
                }
                Err(e) => return Err(e).context("read button events"),
            }
        }
        for i in removed.into_iter().rev() {
            let (path, _) = self.buttons.remove(i);
            self.seen.remove(&path);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touches(events: &[Event]) -> Vec<(Touch, u64)> {
        events
            .iter()
            .filter_map(|e| match *e {
                Event::Touch(t, at) => Some((t, at)),
                Event::Key(..) => None,
            })
            .collect()
    }

    #[test]
    fn tracks_non_zero_slot_tap() {
        let mut tr = TouchTracker::new((0, 1000), (0, 2000), 10);
        let mut out = Vec::new();
        tr.set_slot(1);
        tr.set_tracking_id(7);
        tr.set_x(500);
        tr.set_y(1000);
        tr.commit(1000.0, 2000.0, 10, &mut out);

        tr.set_y(1020);
        tr.commit(1000.0, 2000.0, 20, &mut out);

        tr.set_tracking_id(-1);
        tr.commit(1000.0, 2000.0, 30, &mut out);

        assert_eq!(touches(&out), vec![
            (Touch::Down(500.0, 1000.0), 10),
            (Touch::Move(500.0, 1020.0), 20),
            (Touch::Up, 30),
        ]);
    }

    #[test]
    fn promotes_rolled_over_second_finger_on_lift() {
        let mut tr = TouchTracker::new((0, 1000), (0, 2000), 10);
        let mut out = Vec::new();
        // First finger down on slot 0.
        tr.set_slot(0);
        tr.set_tracking_id(1);
        tr.set_x(200);
        tr.set_y(1500);
        tr.commit(1000.0, 2000.0, 10, &mut out);

        // Second finger lands on slot 1 before slot 0 lifts.
        tr.set_slot(1);
        tr.set_tracking_id(2);
        tr.set_x(800);
        tr.set_y(1500);
        tr.commit(1000.0, 2000.0, 20, &mut out);

        // Slot 0 lifts: emits Up for slot 0 and immediately promotes slot 1.
        tr.set_slot(0);
        tr.set_tracking_id(-1);
        tr.commit(1000.0, 2000.0, 30, &mut out);

        // Slot 1 lifts.
        tr.set_slot(1);
        tr.set_tracking_id(-1);
        tr.commit(1000.0, 2000.0, 40, &mut out);

        assert_eq!(touches(&out), vec![
            (Touch::Down(200.0, 1500.0), 10),
            (Touch::Up, 30),
            (Touch::Down(800.0, 1500.0), 30),
            (Touch::Up, 40),
        ]);
    }

    #[test]
    fn resync_populates_all_slots_and_handles_omitted_coordinates() {
        let mut tr = TouchTracker::new((0, 1000), (0, 2000), 3);
        let mut out = Vec::new();
        // Kernel already holds last coordinates for slot 2.
        tr.apply_resync(0, &[-1, -1, -1], &[10, 20, 300], &[40, 50, 600]);
        tr.commit(1000.0, 2000.0, 10, &mut out);
        assert!(out.is_empty());

        // Touch lands on slot 2 at the same position: kernel omits X/Y.
        tr.set_slot(2);
        tr.set_tracking_id(9);
        tr.commit(1000.0, 2000.0, 20, &mut out);

        // Resync after SYN_DROPPED sees slot 2 lifted and slot 1 down.
        tr.apply_resync(1, &[-1, 10, -1], &[10, 400, 300], &[40, 800, 600]);
        tr.commit(1000.0, 2000.0, 30, &mut out);

        assert_eq!(touches(&out), vec![
            (Touch::Down(300.0, 600.0), 20),
            (Touch::Up, 30),
            (Touch::Down(400.0, 800.0), 30),
        ]);
    }
}
