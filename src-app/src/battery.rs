use std::sync::OnceLock;

static PRESENT: OnceLock<bool> = OnceLock::new();

pub(crate) fn is_present() -> bool {
    PRESENT.get().copied().unwrap_or(false)
}

pub(crate) fn look_for_it() {
    PRESENT.get_or_init(system_has_a_battery);
}

#[cfg(windows)]
fn system_has_a_battery() -> bool {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS {
        ACLineStatus: 0,
        BatteryFlag: 0,
        BatteryLifePercent: 0,
        SystemStatusFlag: 0,
        BatteryLifeTime: 0,
        BatteryFullLifeTime: 0,
    };
    let answered = unsafe { GetSystemPowerStatus(&mut status) } != 0;
    answered && flag_names_a_battery(status.BatteryFlag)
}

#[cfg(any(windows, test))]
fn flag_names_a_battery(flag: u8) -> bool {
    const NO_BATTERY: u8 = 128;
    flag & NO_BATTERY == 0
}

#[cfg(target_os = "macos")]
fn system_has_a_battery() -> bool {
    std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
        .is_ok_and(|answer| String::from_utf8_lossy(&answer.stdout).contains("InternalBattery"))
}

#[cfg(target_os = "linux")]
fn system_has_a_battery() -> bool {
    powers_the_computer(std::path::Path::new("/sys/class/power_supply"))
}

#[cfg(any(target_os = "linux", test))]
fn powers_the_computer(supplies: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(supplies) else {
        return false;
    };
    entries.flatten().any(|supply| {
        let read = |name: &str| std::fs::read_to_string(supply.path().join(name));
        let is_a_battery = read("type").is_ok_and(|kind| kind.trim() == "Battery");
        let is_a_peripheral = read("scope").is_ok_and(|scope| scope.trim() == "Device");
        is_a_battery && !is_a_peripheral
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_names_a_battery_unless_it_has_none_or_does_not_know() {
        for (flag, named) in [(0, true), (1, true), (9, true), (128, false), (255, false)] {
            assert_eq!(flag_names_a_battery(flag), named, "flag {flag}");
        }
    }

    #[test]
    fn the_battery_of_a_mouse_does_not_make_a_laptop() {
        let supplies = tempfile::tempdir().unwrap();
        let add = |name: &str, files: &[(&str, &str)]| {
            let folder = supplies.path().join(name);
            std::fs::create_dir(&folder).unwrap();
            for (file, text) in files {
                std::fs::write(folder.join(file), text).unwrap();
            }
        };
        assert!(!powers_the_computer(&supplies.path().join("missing")));
        add("AC", &[("type", "Mains\n")]);
        add("mouse", &[("type", "Battery\n"), ("scope", "Device\n")]);
        assert!(!powers_the_computer(supplies.path()));
        add("BAT0", &[("type", "Battery\n")]);
        assert!(powers_the_computer(supplies.path()));
    }
}
