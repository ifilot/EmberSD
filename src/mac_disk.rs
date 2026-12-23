//! Parsing and selection policy shared by the GUI and the privileged disk opener.
use crate::transfer::Card;
use anyhow::{Context, Result, ensure};
use plist::Value;
use std::collections::HashSet;

fn field<'a>(v: &'a Value, k: &str) -> Option<&'a Value> {
    v.as_dictionary()?.get(k)
}
fn string<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    field(v, k)?.as_string()
}
fn flag(v: &Value, k: &str) -> Option<bool> {
    field(v, k)?.as_boolean()
}
fn array<'a>(v: &'a Value, k: &str) -> Option<&'a [Value]> {
    Some(field(v, k)?.as_array()?)
}
pub fn number(name: &str) -> Option<u32> {
    let id = name.strip_prefix("disk")?.parse().ok()?;
    (format!("disk{id}") == name).then_some(id)
}
pub fn whole_disks(list: &Value) -> Result<Vec<u32>> {
    Ok(array(list, "WholeDisks")
        .context("Missing disk list")?
        .iter()
        .filter_map(|v| number(v.as_string()?))
        .collect())
}

// A startup volume may be a snapshot on a synthesized APFS disk. Protect
// every underlying physical store, including external startup disks.
pub fn stores(info: &Value, apfs: &Value) -> Result<HashSet<u32>> {
    let parent = string(info, "ParentWholeDisk")
        .or_else(|| string(info, "DeviceIdentifier"))
        .context("Missing volume parent")?;
    let container = string(info, "APFSContainerReference").unwrap_or(parent);
    if let Some(c) = array(apfs, "Containers").and_then(|cs| {
        cs.iter()
            .find(|c| string(c, "ContainerReference") == Some(container))
    }) {
        let mut ids = HashSet::new();
        for store in array(c, "PhysicalStores").context("Missing APFS stores")? {
            let disk = string(store, "DeviceIdentifier").context("Missing store identifier")?;
            let base = disk
                .strip_prefix("disk")
                .context("Unknown APFS store")?
                .split('s')
                .next()
                .unwrap();
            ids.insert(number(&format!("disk{base}")).context("Invalid APFS store")?);
        }
        ensure!(!ids.is_empty(), "No backing disks found");
        return Ok(ids);
    }
    ensure!(
        string(info, "APFSContainerReference").is_none()
            && string(info, "FilesystemType") != Some("apfs")
            && string(info, "VirtualOrPhysical") != Some("Virtual"),
        "Cannot resolve the backing disks."
    );
    Ok(HashSet::from([
        number(parent).context("Unknown disk identifier")?
    ]))
}

pub fn candidate(info: &Value, id: u32) -> Option<Card> {
    let bus = string(info, "BusProtocol")?;
    let internal = flag(info, "Internal")?;
    let sd = matches!(bus, "Secure Digital" | "SD" | "SDXC");
    if !(sd || (bus == "USB" && !internal))
        || !flag(info, "Whole")?
        || !flag(info, "RemovableMedia")?
        || flag(info, "OSInternalMedia") == Some(true)
        || string(info, "VirtualOrPhysical") == Some("Virtual")
        || number(string(info, "DeviceIdentifier")?)? != id
        || string(info, "DeviceNode")? != format!("/dev/disk{id}")
    {
        return None;
    }
    let size = field(info, "TotalSize")
        .or_else(|| field(info, "IOKitSize"))?
        .as_unsigned_integer()?;
    let sector = field(info, "DeviceBlockSize")?.as_unsigned_integer()?;
    if size == 0 || !matches!(sector, 512 | 1024 | 2048 | 4096) || !size.is_multiple_of(sector) {
        return None;
    }
    let model = string(info, "MediaName")
        .filter(|s| !s.is_empty())
        .or_else(|| string(info, "IORegistryEntryName"))
        .unwrap_or(bus);
    let serial = format!(
        "{bus}|{}|{}",
        string(info, "DeviceTreePath").unwrap_or_default(),
        string(info, "DiskUUID").unwrap_or_default()
    );
    Some(Card {
        id,
        model: model.to_owned(),
        size,
        sector: sector as usize,
        serial,
        change: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn usb() -> Value {
        plist::from_bytes(
            br#"<plist version="1.0"><dict>
    <key>DeviceIdentifier</key><string>disk4</string>
    <key>DeviceNode</key><string>/dev/disk4</string>
    <key>Whole</key><true/><key>RemovableMedia</key><true/>
    <key>Internal</key><false/><key>BusProtocol</key><string>USB</string>
    <key>TotalSize</key><integer>32000000000</integer>
    <key>DeviceBlockSize</key><integer>512</integer>
    </dict></plist>"#,
        )
        .unwrap()
    }
    #[test]
    fn usb_and_builtin_sd() {
        let list=Value::from_reader_xml(&b"<plist><dict><key>WholeDisks</key><array><string>disk4</string><string>disk4s1</string></array></dict></plist>"[..]).unwrap();
        assert_eq!(whole_disks(&list).unwrap(), vec![4]);
        let mut info = usb();
        assert_eq!(candidate(&info, 4).unwrap().size, 32000000000);
        let d = info.as_dictionary_mut().unwrap();
        d.insert("Internal".into(), true.into());
        d.insert("BusProtocol".into(), "Secure Digital".into());
        assert!(candidate(&info, 4).is_some());
    }
    #[test]
    fn reject_unsafe_media() {
        for (k, v) in [
            ("Whole", false.into()),
            ("Internal", true.into()),
            ("BusProtocol", "Disk Image".into()),
            ("RemovableMedia", false.into()),
            ("DeviceNode", "/dev/disk3".into()),
            ("VirtualOrPhysical", "Virtual".into()),
            ("DeviceBlockSize", 0u64.into()),
            ("OSInternalMedia", true.into()),
        ] {
            let mut info = usb();
            info.as_dictionary_mut().unwrap().insert(k.into(), v);
            assert!(candidate(&info, 4).is_none(), "{k}");
        }
        assert!(candidate(&usb(), 3).is_none());
        for s in ["disk1s2", "disk04", "disk-1", "/dev/disk4", "disk1;exit"] {
            assert_eq!(number(s), None)
        }
    }
    #[test]
    fn protects_all_startup_stores() {
        let root=Value::from_reader_xml(&b"<plist><dict><key>ParentWholeDisk</key><string>disk8</string><key>APFSContainerReference</key><string>disk8</string></dict></plist>"[..]).unwrap();
        let data = Value::from_reader_xml(
            &br#"<plist><dict><key>Containers</key><array><dict>
        <key>ContainerReference</key><string>disk8</string><key>PhysicalStores</key><array>
        <dict><key>DeviceIdentifier</key><string>disk1s2</string></dict>
        <dict><key>DeviceIdentifier</key><string>disk10s1</string></dict>
        </array></dict></array></dict></plist>"#[..],
        )
        .unwrap();
        assert_eq!(stores(&root, &data).unwrap(), HashSet::from([1, 10]));
        assert!(stores(&root, &usb()).is_err());
    }
}
