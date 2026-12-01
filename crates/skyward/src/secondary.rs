//! Read-only, release-pinned PixelOS partition view. Never changes build properties
//! or shadow-maps a physical partition by its dm name.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use skyward_block::{area::HEADER, dm, mount};
use skyward_vab::{Mounted, Slot};
use std::{
    fs,
    io::Read,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
};

const MAP: &str = "skyward-m2392-active-ro";
const BYTES: u64 = 5_139_529_728;
const ROOT_SHA: &str = "0608cfaddd4ea4d3422ecd61caa780640f0c310f51d0f2cc3504fcc9fe031425";

pub struct View {
    pub partitions: Vec<Mounted>,
    mounts: Vec<PathBuf>,
    loops: Vec<PathBuf>,
    dm_created: bool,
    retained: bool,
}
impl Drop for View {
    fn drop(&mut self) {
        if self.retained {
            return;
        }
        for path in self.mounts.iter().skip(1).rev() {
            let _ = mount::umount(path);
        }
        for path in self.loops.iter().rev() {
            if let Ok(f) = fs::File::open(path) {
                unsafe {
                    libc::ioctl(f.as_raw_fd(), 0x4c01 as libc::Ioctl, 0);
                }
            }
        }
        if let Some(path) = self.mounts.first() {
            let _ = mount::umount(path);
        }
        if self.dm_created {
            let _ = dm::remove(MAP);
        }
    }
}
impl View {
    pub fn retain_until_reboot(&mut self) {
        self.retained = true;
    }
    pub fn open(slot: Slot, st: &skyward_systems::State, isolated_probe: bool) -> Result<Self> {
        ensure!(
            slot == Slot::A
                && st.occupied.as_deref() == Some("_a")
                && st.switching.is_none()
                && st.written.is_some(),
            "ambiguous secondary boot set"
        );
        ensure!(
            skyward_systems::install::held(st, slot)? == skyward_systems::Held::Recorded,
            "rewritten secondary boot pair"
        );
        let sys = st.system.as_ref().context("no secondary recorded")?;
        ensure!(sys.id == "pixelos17-m2392" && sys.filesystem == "erofs", "unexpected secondary");
        let (bytes, digest, path) = match sys.version.as_str() {
            "aston-20261109-k618.33-dev2" => (BYTES, ROOT_SHA, "/data/skyward/systems/pixelos17-m2392.img"),
            "aston-20261109-k618.33-dev7" => (5280088064, "fda45846713587a0eeaa03f3f2bac68d8c64509de2792e0670cfb9b353c674e2", "/data/skyward/systems/dev7/pixelos17-m2392.img"),
            "aston-20261109-k618.33-dev8" => (5280092160, "ac0eabdfcdb5d175cda51d1dfbb2b83c5758f0015b5c4a22cd445fef2198b5a1", "/data/skyward/systems/dev8/pixelos17-m2392.img"),
            "aston-20261109-k618.33-dev9" => (5280473088, "24975f474c3147a748102ff8bd1e4227068d9f319415677de4fb417e1b5868d7", "/data/skyward/systems/dev9/pixelos17-m2392.img"),
            "aston-20261109-k618.33-dev10" => (5280481280, "db445499893adf4d1f38c0bf3d72cdcaf252ef750970006df9ec68a2d2b1ea6c", "/data/skyward/systems/dev10/pixelos17-m2392.img"),
            "aston-20261109-k618.33-dev10p" => (5280481280, "c33f0b285a0e24803b038cb82f4b97b6e8df37810a62bf4356ca31c88f5a1a18", "/data/skyward/systems/dev10p/pixelos17-m2392.img"),
            _ => anyhow::bail!("secondary not release-pinned"),
        };
        let a = &sys.root;
        ensure!(
            a.partition == "userdata"
                && a.file == Path::new(path),
            "unexpected secondary area"
        );
        let backing = Path::new(skyward_block::BY_NAME).join("userdata");
        let size = skyward_block::size_bytes(&backing)?;
        let mut total = 0u64;
        for &(off, len) in &a.extents {
            ensure!(
                len > 0 && off.checked_add(len).is_some_and(|end| end <= size),
                "extent out of range"
            );
            total = total.checked_add(len).context("extent overflow")?;
        }
        ensure!(total >= a.size && a.size >= HEADER + bytes, "bad area size");
        a.check_header()?;
        let mut v = Self {
            partitions: Vec::new(),
            mounts: Vec::new(),
            loops: Vec::new(),
            dm_created: false,
            retained: false,
        };
        ensure!(
            dm::status(MAP)?.is_none(),
            "previous secondary mapping still present"
        );
        let dev = dm::create(
            MAP,
            &a.targets(HEADER, bytes, skyward_block::devnum(backing)?)?,
            true,
        )?;
        v.dm_created = true;
        let mut file = fs::File::open(&dev)?;
        let mut hash = Sha256::new();
        let mut buf = vec![0; 1 << 20];
        let mut count = 0;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            count += n as u64;
        }
        drop(file);
        ensure!(
            count == bytes && hex::encode(hash.finalize()) == digest,
            "unrecognized secondary rootfs"
        );
        let root = Path::new("/tmp/m2392-pixelos-root");
        let opts = ["ro", "nodev", "nosuid"].map(str::to_owned);
        fs::create_dir_all(root)?;
        ensure!(!mount::is_mount_point(root)?, "secondary mount busy");
        mount::mount(&dev, root, "erofs", &opts)?;
        v.mounts.push(root.to_owned());
        for (base, kind) in [
            ("system", "ext4"),
            ("system_ext", "ext4"),
            ("product", "ext4"),
            ("vendor", "ext4"),
            ("odm", "ext4"),
            ("system_dlkm", "erofs"),
            ("vendor_dlkm", "erofs"),
        ] {
            let image = root.join("images").join(format!("{base}.img"));
            let meta = image.symlink_metadata()?;
            ensure!(meta.is_file(), "missing regular image {base}");
            let at = skyward_vab::mount_point(base);
            ensure!(
                isolated_probe || !mount::is_mount_point(&at)?,
                "refusing to cover a live mount at {}",
                at.display()
            );
            fs::create_dir_all(&at)?;
            let node = skyward_block::loopdev::attach(&image, 0, meta.len())?;
            v.loops.push(node.clone());
            let mut options = vec!["ro".to_owned(), "nodev".to_owned()];
            if kind == "ext4" {
                options.push("noload".into());
            }
            mount::mount(&node, &at, kind, &options)?;
            v.mounts.push(at.clone());
            v.partitions.push(Mounted {
                partition: format!("{base}_a"),
                device: node,
                mount_point: at,
                filesystem: kind.into(),
            });
        }
        Ok(v)
    }
}
pub fn inspect() -> Result<()> {
    ensure!(
        unsafe { libc::unshare(libc::CLONE_NEWNS) } == 0,
        "private mount namespace unavailable"
    );
    ensure!(
        unsafe {
            libc::mount(
                std::ptr::null(),
                c"/".as_ptr(),
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            )
        } == 0,
        "cannot privatize mounts"
    );
    let slot = skyward_vab::current_slot()?.context("no slot")?;
    let state = skyward_systems::install::state()?;
    let v = View::open(slot, &state, true)?;
    let props = skyward_info::props_from_mounts(slot, &v.partitions)?;
    for name in super::BUILD_VERSION {
        let val = props
            .get(name)
            .with_context(|| format!("missing secondary {name}"))?;
        println!(
            "{name}: selected={val}, recovery={}",
            skyward_sys::prop(name).unwrap_or_default()
        );
    }
    println!(
        "verified {n} read-only partitions; no KeyMint calls",
        n = v.partitions.len()
    );
    Ok(())
}
