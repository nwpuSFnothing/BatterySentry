use super::*;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const BUILTINS: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/devices.rs"));
const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 256 * 1024;
const MAX_TOTAL: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Layer {
    direct: HashMap<String, Device>,
    profiles: HashMap<(u16, u16), Model>,
    omni: HashMap<u16, Model>,
    identities: Vec<(String, Identity)>,
}
impl Layer {
    fn add(&mut self, source: &str, text: &str) -> io::Result<()> {
        let pack: Pack = toml::from_str(text).map_err(|e| invalid(e.to_string()))?;
        if pack.schema_version != 1
            || !valid_name(&pack.pack_version)
            || (pack.devices.is_empty() && pack.models.is_empty() && pack.adapters.is_empty())
        {
            return Err(invalid(
                "expected nonempty schema_version=1 pack with pack_version",
            ));
        }
        for device in pack.devices {
            device.validate()?;
            if self.direct.insert(device.id.clone(), device).is_some() {
                return Err(invalid("duplicate device id"));
            }
        }
        for fields in pack.adapters {
            let (vid, pid, m) = Model::parse(fields)?;
            let conflict = if m.table == Table::Omni {
                self.omni.insert(pid, m)
            } else {
                self.profiles.insert((vid, pid), m)
            };
            if conflict.is_some() {
                return Err(invalid(format!("duplicate adapter {vid:04X}:{pid:04X}")));
            }
        }
        self.identities
            .extend(pack.models.into_iter().map(|m| (source.to_owned(), m)));
        Ok(())
    }
    fn apply_identities(&mut self, items: Vec<(String, Identity)>) -> io::Result<()> {
        let mut seen = HashSet::new();
        for (path, m) in items {
            let err = || {
                invalid(format!(
                    "{path}: invalid, conflicting or unknown identity for {}",
                    m.receiver
                ))
            };
            let d = self.direct.get_mut(&m.receiver).ok_or_else(err)?;
            if !valid_name(&m.name) {
                return Err(err());
            }
            match (d.protocol, m.cid, m.mid, m.psd) {
                (Protocol::AtkNkV1, Some(cid), Some(ids), None)
                    if !ids.is_empty() && ids.len() <= 256 =>
                {
                    for mid in ids {
                        if !seen.insert((m.receiver.clone(), [cid, 0, 0, 0, 0, 0], mid)) {
                            return Err(err());
                        }
                        d.atk.insert((cid, mid), m.name.clone());
                    }
                }
                (Protocol::AulaPsdV1, None, None, Some(psd)) => {
                    if !seen.insert((m.receiver.clone(), psd, 0)) {
                        return Err(err());
                    }
                    d.aula.insert(psd, m.name);
                }
                _ => return Err(err()),
            }
        }
        Ok(())
    }
    fn merge(mut self, external: Layer, files: usize) -> io::Result<Catalog> {
        let identities = std::mem::take(&mut self.identities);
        self.apply_identities(identities)?;
        for (id, mut device) in external.direct {
            if let Some(old) = self.direct.remove(&id) {
                if old.protocol != device.protocol {
                    return Err(invalid(format!("cannot change protocol of {id}")));
                }
                device.atk = old.atk;
                device.aula = old.aula;
            }
            self.direct.insert(id, device);
        }
        self.apply_identities(external.identities)?;
        for (key, model) in external.profiles {
            if self
                .profiles
                .get(&key)
                .is_some_and(|m| m.table != model.table)
            {
                return Err(invalid(format!("adapter protocol conflict: {key:?}")));
            }
            self.profiles.insert(key, model);
        }
        self.omni.extend(external.omni);
        let mut catalog = Catalog {
            profiles: self.profiles,
            omni: self.omni,
            files,
            ..Catalog::default()
        };
        for d in self.direct.into_values() {
            let key = (d.vid, d.pid);
            if catalog.profiles.contains_key(&key) || catalog.direct.insert(key, d).is_some() {
                return Err(invalid(format!(
                    "conflicting USB device {:04X}:{:04X}",
                    key.0, key.1
                )));
            }
        }
        catalog.vendors.extend(
            catalog
                .direct
                .keys()
                .chain(catalog.profiles.keys())
                .map(|key| key.0),
        );
        Ok(catalog)
    }
}

fn pack_files(root: &Path) -> io::Result<Vec<PathBuf>> {
    let dirs = match fs::read_dir(root) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    let mut paths = Vec::new();
    for dir in dirs {
        let dir = dir?;
        if !dir.file_type()?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(dir.path())? {
            let entry = entry?;
            let path = entry.path();
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
                && entry.file_type()?.is_file()
            {
                if paths.len() >= MAX_FILES {
                    return Err(invalid("too many device files"));
                }
                paths.push(path);
            }
        }
    }
    paths.sort();
    Ok(paths)
}

impl Catalog {
    pub fn directory() -> io::Result<PathBuf> {
        Ok(std::env::current_exe()?.with_file_name("devices"))
    }
    fn build(external: Layer, files: usize) -> io::Result<Self> {
        let mut base = Layer::default();
        for &(path, text) in BUILTINS {
            base.add(path, text)
                .map_err(|e| invalid(format!("embedded {path}: {e}")))?;
        }
        base.merge(external, files)
    }
    pub fn load(root: &Path) -> io::Result<Self> {
        let paths = pack_files(root)?;
        let mut layer = Layer::default();
        let mut total = 0;
        for path in &paths {
            let mut text = String::new();
            fs::File::open(path)?
                .take(MAX_BYTES + 1)
                .read_to_string(&mut text)
                .map_err(|e| invalid(format!("{}: {e}", path.display())))?;
            total += text.len();
            if text.len() as u64 > MAX_BYTES || total > MAX_TOTAL {
                return Err(invalid(format!(
                    "device pack size limit exceeded: {}",
                    path.display()
                )));
            }
            layer
                .add(
                    &path.display().to_string(),
                    text.trim_start_matches('\u{feff}'),
                )
                .map_err(|e| invalid(format!("{}: {e}", path.display())))?;
        }
        Self::build(layer, paths.len())
    }
    pub fn startup() -> Self {
        Self::directory()
            .and_then(|dir| Self::load(&dir))
            .unwrap_or_else(|error| {
                eprintln!("Device packs: {error}; using embedded database");
                let mut catalog =
                    Self::build(Layer::default(), 0).expect("validated embedded device database");
                catalog.fallback = true;
                catalog
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn extra(text: &str) -> io::Result<Catalog> {
        let mut layer = Layer::default();
        layer.add(
            "fixture",
            &format!("schema_version=1\npack_version='test'\n{text}"),
        )?;
        Catalog::build(layer, 1)
    }
    #[test]
    fn partial_identity_patch_preserves_other_models() {
        let c = extra("[[models]]\nreceiver='atk-nk-receiver'\ncid=2\nmid=[13,100]\nname='Test'")
            .unwrap();
        let d = &c.direct[&(0x373b, 0x1216)];
        assert_eq!(d.atk[&(2, 13)], "Test");
        assert_eq!(d.atk[&(2, 100)], "Test");
        assert_eq!(d.atk[&(2, 4)], "ATK A9 Plus NK");
        assert!(!d.atk.contains_key(&(2, 0xffff)));
        assert!(
            !c.direct[&(0x3554, 0xfa09)]
                .aula
                .contains_key(&[3, 0, 0, 0, 2, 11])
        );
    }
    #[test]
    fn new_vendor_enters_candidate_index_without_native_registration() {
        let c =
            extra("[[adapters]]\nprotocol='compx'\nname='New'\nvid=0x1234\npid=0x5678").unwrap();
        assert!(c.candidate(0x1234, 0x5678));
        assert_eq!(c.profile(0x1234, 0x5678).unwrap().name, "New");
    }
    #[test]
    fn rejects_conflicting_unknown_and_unsafe_settings() {
        for bad in [
            "[[adapters]]\nprotocol='headset'\nvid=0x1038\npid=1\nname='No'\nfamily=10",
            "[[adapters]]\nprotocol='corsair'\nvid=0x1b1c\npid=1\nname='No'\nroute='unknown'",
            "[[models]]\nreceiver='unknown'\nname='No'\npsd=[1,2,3,4,5,6]",
            "[[models]]\nreceiver='atk-nk-receiver'\ncid=2\nmid=[4,4]\nname='No'",
            "[[adapters]]\nprotocol='steel'\nvid=0x1038\npid=1\nname='No'\ninterface=0\ncommand=0xff",
            "[[adapters]]\nprotocol='compx'\nname='No'\nvid=0x373b\npid=0x1216",
            "[[adapters]]\nprotocol='compx'\nvid=1\npid=1\nname='No'\nwrite=[1]",
        ] {
            assert!(extra(bad).is_err(), "{bad}");
        }
        let source = include_str!("../../../../devices/atk/receivers.toml");
        for (a, b) in [
            ("attempts = 3", "attempts = 50"),
            ("schema_version = 1", "schema_version = 2"),
            ("0xFF05", "0x0001"),
            ("atk_nk_v1", "arbitrary"),
        ] {
            assert!(
                Layer::default()
                    .add("fixture", &source.replace(a, b))
                    .is_err()
            );
        }
    }
    #[test]
    fn migrated_razer_profiles_keep_the_legacy_effective_wait() {
        let catalog = Catalog::build(Layer::default(), 0).unwrap();
        for row in include_str!("../../../../protocols/razer.csv")
            .lines()
            .skip(1)
        {
            let fields: Vec<_> = row.split(',').collect();
            let pid = u16::from_str_radix(&fields[0][2..], 16).unwrap();
            // The original CSV parser rejected underscores, then clamped to 1 ms.
            let legacy = fields[4].parse::<i32>().unwrap_or(-1).max(1000);
            assert_eq!(
                catalog
                    .profile(0x1532, pid)
                    .unwrap()
                    .number("wait_us")
                    .max(1000),
                legacy
            );
        }
    }

    #[test]
    fn builtins_are_complete_and_external_tree_round_trips() {
        let base = Catalog::build(Layer::default(), 0).unwrap();
        assert!(base.direct.len() >= 2);
        assert!(base.profiles.len() >= 347);
        for (vid, pid, table) in [
            (0x1038, 0x12e5, Table::Headset(4)),
            (0x03f0, 0x06be, Table::Headset(10)),
            (
                0x1b1c,
                0x0a40,
                Table::Corsair(super::super::CorsairRoute::Session),
            ),
            (0x054c, 0x0df2, Table::DualSense),
            (0x054c, 0x0ba0, Table::DualShock4),
            (0x0b05, 0x1ace, Table::OmniReceiver),
        ] {
            assert_eq!(base.profile(vid, pid).unwrap().table, table);
        }
        assert!(base.omni.len() >= 18);
        let loaded = Catalog::load(Path::new("../../devices")).unwrap();
        assert_eq!(loaded.files, BUILTINS.len());
        assert_eq!(
            loaded.direct[&(0x373b, 0x1216)].atk[&(2, 13)],
            "ATK A9 Plus NK"
        );
        assert_eq!(
            loaded.direct[&(0x3554, 0xfa09)].aula[&[3, 0, 0, 0, 1, 11]],
            "AULA F87 Pro"
        );
    }
}
