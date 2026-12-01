//! The m2392 PixelOS private data volume is a writable Android DSU image.
//! The original data partition remains HyperOS's volume.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use skyward_block::dm::Target;
use skyward_lp::{Extent, Metadata};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
pub const RECORD: &str = "pixelos-data.toml";
use skyward_block::fstab::{PIXELOS_DATA as DEVICE, PIXELOS_KEYS as KEY_DIR};
const DSU: &str = "/metadata/gsi/dsu";
const IMAGE: &str = "userdata_gsi";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateData {
    pub bytes: u64,
    pub lp_sha256: String,
    pub pixel_root_id: String,
}
impl PrivateData {
    pub fn load(state_file: &Path) -> Result<Option<Self>> {
        let path = state_file.with_file_name(RECORD);
        let text = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
        };
        let record: Self = toml::from_str(&text).context("read PixelOS private-data record")?;
        ensure!(
            record.bytes >= 4096 && record.bytes.is_multiple_of(4096),
            "invalid private data volume size"
        );
        ensure!(
            record.lp_sha256.len() == 64 && record.lp_sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid image-map digest"
        );
        Ok(Some(record))
    }
    pub fn check_system(&self, state: &crate::State, slot: skyward_vab::Slot) -> Result<()> {
        let system = state.system.as_ref().context("missing PixelOS secondary")?;
        ensure!(
            slot == skyward_vab::Slot::A
                && system.id == "pixelos17-m2392"
                && system.root.id == self.pixel_root_id,
            "private data belongs to a different installation"
        );
        Ok(())
    }
    fn layout(&self, dsu: &Path) -> Result<Metadata> {
        ensure!(
            fs::read(dsu.join("active"))? == b"pixelos",
            "unexpected active DSU slot"
        );
        let slot = dsu.join("pixelos");
        ensure!(
            fs::read(slot.join("complete"))? == b"OK",
            "incomplete PixelOS data installation"
        );
        ensure!(
            fs::read_to_string(slot.join("install_dir"))?.trim_end_matches('/')
                == "/data/gsi/dsu/pixelos",
            "unexpected DSU directory"
        );
        let key_file = slot.join("metadata_encryption_dir");
        ensure!(
            fs::read_to_string(key_file)? == KEY_DIR,
            "unexpected private metadata key directory"
        );
        let data = fs::read(slot.join("lp_metadata"))?;
        ensure!(
            hex::encode(Sha256::digest(&data)) == self.lp_sha256,
            "private data image map changed"
        );
        skyward_lp::read_image_bytes(&data)
    }
    fn targets(&self, md: &Metadata, device: (u32, u32), raw_bytes: u64) -> Result<Vec<Target>> {
        let [disk] = md.block_devices.as_slice() else {
            anyhow::bail!("private image must use one backing partition")
        };
        let [image] = md.partitions.as_slice() else {
            anyhow::bail!("expected only a private data image")
        };
        ensure!(
            disk.partition_name == "userdata" && disk.size == raw_bytes,
            "unexpected backing partition"
        );
        ensure!(
            image.name == IMAGE && image.attributes == 0,
            "expected a writable userdata_gsi image"
        );
        let mut targets = Vec::new();
        let mut ranges = Vec::new();
        let mut total = 0u64;
        for extent in &image.extents {
            let Extent::Linear {
                device: 0,
                sector,
                sectors,
            } = *extent
            else {
                anyhow::bail!("nonlinear private data image")
            };
            let end = sector.checked_add(sectors).context("extent overflow")?;
            ensure!(
                sectors > 0
                    && sector.is_multiple_of(8)
                    && sectors.is_multiple_of(8)
                    && end <= raw_bytes / 512,
                "invalid private data extent"
            );
            total = total.checked_add(sectors).context("volume size overflow")?;
            ranges.push((sector, end));
            targets.push(Target::Linear {
                sectors,
                device,
                offset: sector,
            });
        }
        ranges.sort_unstable();
        ensure!(
            ranges.windows(2).all(|r| r[0].1 <= r[1].0),
            "overlapping private data extents"
        );
        ensure!(total == self.bytes / 512, "private data image size changed");
        Ok(targets)
    }
    /// Validate the pinned image before changing which kernel will boot.
    /// The data volume, the secondary root and the boot store share userdata.
    pub fn check_private_volume(&self, state: &crate::State) -> Result<()> {
        let root = &state.system.as_ref().context("missing PixelOS root")?.root;
        let store = &state.store.as_ref().context("missing boot store")?.area;
        let targets = self.validated_targets()?;
        for area in [root, store] {
            ensure!(
                area.partition == "userdata",
                "unexpected Skyward backing partition"
            );
            for &(start, size) in &area.extents {
                let end = start.checked_add(size).context("Skyward extent overflow")?;
                for t in &targets {
                    let Target::Linear {
                        sectors, offset, ..
                    } = t
                    else {
                        anyhow::bail!("nonlinear private volume");
                    };
                    ensure!(
                        end <= offset * 512 || start >= (offset + sectors) * 512,
                        "private volume overlaps the Skyward root or boot store"
                    );
                }
            }
        }
        ensure!(
            !Path::new(DSU).join("one_shot_boot").try_exists()?,
            "PixelOS data requires persistent DSU mode"
        );
        Ok(())
    }
    /// Disable the private volume before replacing any boot partition. Arm it
    /// only after the PixelOS boot pair is durable and before clearing the
    /// switch journal. An interrupted switch then follows the same ordering.
    pub fn select(&self, pixelos: bool) -> Result<()> {
        let dsu = Path::new(DSU);
        let path = dsu.join("install_status");
        if !pixelos && !path.try_exists()? && !dsu.join("booted").try_exists()? {
            return Ok(());
        }
        ensure!(
            fs::read(dsu.join("active"))? == b"pixelos",
            "another DSU is selected"
        );
        let previous = fs::read_to_string(&path)?;
        ensure!(
            // Recovery can lose power between truncation and the status write.
            // Any prefix of our disabled marker can be completed on journal replay.
            previous == "ok"
                || "disabled".starts_with(&previous)
                || previous.parse::<u32>().is_ok(),
            "unexpected DSU boot status"
        );
        let value = if pixelos { "0" } else { "disabled" };
        if !pixelos {
            // Android removes this transient marker at first‑stage mount.
            // Clear it before HyperOS can read a fstab during early boot.
            match fs::remove_file(dsu.join("booted")) {
                Ok(()) => fs::File::open(dsu)?.sync_all()?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
        if value == previous {
            return Ok(());
        }
        let mut fd = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)?;
        fd.write_all(value.as_bytes())?;
        fd.sync_all()?;
        ensure!(
            fs::read_to_string(&path)? == value,
            "DSU status readback failed"
        );
        Ok(())
    }
    fn validated_targets(&self) -> Result<Vec<Target>> {
        let raw = Path::new(skyward_block::BY_NAME).join("userdata");
        self.targets(
            &self.layout(Path::new(DSU))?,
            skyward_block::devnum(&raw)?,
            skyward_block::size_bytes(&raw)?,
        )
    }
    pub fn map_for_recovery(&self) -> Result<()> {
        use skyward_block::dm;
        let entries = skyward_block::fstab::read("/data")?;
        ensure!(
            skyward_block::fstab::uses_pixelos_data(&entries)?,
            "PixelOS fstab does not select private data exclusively"
        );
        let targets = self.validated_targets()?;
        let node = match dm::status(IMAGE)? {
            None => dm::create(IMAGE, &targets, false)?,
            Some((_, minor)) => {
                let live = dm::table(IMAGE)?;
                ensure!(
                    live.len() == targets.len() && !dm::readonly(IMAGE)?,
                    "existing private map differs"
                );
                let mut start = 0;
                for (a, b) in live.iter().zip(&targets) {
                    let Target::Linear {
                        sectors,
                        device: (major, minor),
                        offset,
                    } = b
                    else {
                        unreachable!()
                    };
                    ensure!(
                        a.kind == "linear"
                            && a.start == start
                            && a.sectors == *sectors
                            && a.text.trim() == format!("{major}:{minor} {offset}"),
                        "existing private map differs"
                    );
                    start += sectors;
                }
                PathBuf::from(format!("/dev/block/dm‑{minor}"))
            }
        };
        let alias = Path::new(DEVICE);
        if !alias.try_exists()? {
            fs::create_dir_all(alias.parent().unwrap())?;
            if let Err(e) = std::os::unix::fs::symlink(&node, alias) {
                match e.kind() {
                    std::io::ErrorKind::AlreadyExists => {}
                    _ => return Err(e.into()),
                }
            }
        }
        ensure!(
            skyward_block::devnum(alias)? == skyward_block::devnum(node)?,
            "incorrect private‑volume alias"
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use skyward_lp::{BlockDevice, Geometry, Partition};
    fn record() -> PrivateData {
        PrivateData {
            bytes: 8192,
            lp_sha256: "00".repeat(32),
            pixel_root_id: "device".into(),
        }
    }
    fn image() -> Metadata {
        Metadata {
            geometry: Geometry {
                metadata_max_size: 262144,
                metadata_slot_count: 1,
                logical_block_size: 4096,
            },
            major_version: 10,
            minor_version: 0,
            header_flags: 0,
            damaged: vec![],
            groups: vec![],
            block_devices: vec![BlockDevice {
                partition_name: "userdata".into(),
                first_logical_sector: 0,
                alignment: 4096,
                alignment_offset: 0,
                size: 32768,
            }],
            partitions: vec![Partition {
                name: "userdata_gsi".into(),
                attributes: 0,
                group: 0,
                extents: vec![
                    Extent::Linear {
                        device: 0,
                        sector: 32,
                        sectors: 8,
                    },
                    Extent::Linear {
                        device: 0,
                        sector: 8,
                        sectors: 8,
                    },
                ],
            }],
        }
    }
    #[test]
    fn discontiguous_data_keeps_its_logical_order() {
        let map = record().targets(&image(), (8, 16), 32768).unwrap();
        assert!(matches!(
            map.as_slice(),
            [
                Target::Linear { offset: 32, .. },
                Target::Linear { offset: 8, .. }
            ]
        ));
    }
    #[test]
    fn refuse_a_changed_backing_device_or_writable_range() {
        let mut md = image();
        md.block_devices[0].partition_name = "super".into();
        assert!(record().targets(&md, (8, 16), 32768).is_err());
        for extent in [
            Extent::Zero { sectors: 8 },
            Extent::Linear {
                device: 1,
                sector: 16,
                sectors: 8,
            },
            Extent::Linear {
                device: 0,
                sector: 32,
                sectors: 8,
            },
            Extent::Linear {
                device: 0,
                sector: 64,
                sectors: 8,
            },
            Extent::Linear {
                device: 0,
                sector: 24,
                sectors: 16,
            },
        ] {
            let mut md = image();
            md.partitions[0].extents[1] = extent;
            assert!(record().targets(&md, (8, 16), 32768).is_err());
        }
    }
}
