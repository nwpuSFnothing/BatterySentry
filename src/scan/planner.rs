use crate::{drivers::DeviceDriver, hid::Interface, receivers};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Plan<'a> {
    pub direct: Vec<(&'a Interface, &'a dyn DeviceDriver)>,
    pub groups: HashMap<String, Vec<Interface>>,
}

pub(super) fn plan<'a>(
    interfaces: &'a [Interface],
    drivers: &'a [Box<dyn DeviceDriver>],
) -> Plan<'a> {
    let mut plan = Plan::default();
    for iface in interfaces {
        if let Some(driver) = drivers.iter().find(|d| d.matches(iface)) {
            plan.direct.push((iface, driver.as_ref()));
        } else if receivers::supported(iface) {
            plan.groups
                .entry(receivers::key(iface))
                .or_default()
                .push(iface.clone());
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_driver_precedes_grouping_and_distinct_receivers_stay_separate() {
        let atk = Interface {
            path: "atk".into(),
            vid: 0x373b,
            pid: 0x1216,
            page: 0xff05,
            usage: 2,
            input_len: 64,
            output_len: 64,
            feature_len: 0,
            product: String::new(),
            battery_features: vec![],
        };
        let logi = |instance, mi| Interface {
            path: format!("hid#vid_046d&mi_{mi}#{instance}&000{mi}"),
            vid: 0x046d,
            ..atk.clone()
        };
        let interfaces = [logi('a', 1), logi('a', 2), logi('b', 1), atk];
        let drivers = crate::drivers::registry();
        let jobs = plan(&interfaces, &drivers);
        assert_eq!(jobs.direct.len(), 1);
        assert_eq!(jobs.direct[0].1.brand(), "ATK");
        assert_eq!(jobs.groups.len(), 2);
        assert_eq!(jobs.groups["hid#vid_046d#a"].len(), 2);
    }
}
