//! "Block internet" rules, made through Windows Firewall's own interface (no helper programs).
use windows::core::{Result, BSTR};
use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::NetworkManagement::WindowsFirewall::{
    INetFwPolicy2, INetFwRule, INetFwRules, NetFwPolicy2, NetFwRule, NET_FW_ACTION_BLOCK, NET_FW_PROFILE2_ALL, NET_FW_RULE_DIR_OUT,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

fn with_rules<T>(f: impl FnOnce(&INetFwRules) -> Result<T>) -> std::result::Result<T, String> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok(); // fails harmlessly if the thread has COM already
        let result = CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)
            .and_then(|policy| policy.Rules())
            .and_then(|rules| f(&rules)); // the COM objects are gone before CoUninitialize
        if com {
            CoUninitialize();
        }
        result.map_err(|e| format!("Windows Firewall: {}", e.message()))
    }
}

/// Stop `program` from connecting out. Changing rules needs administrator rights.
pub fn block(name: &str, program: &str) -> std::result::Result<(), String> {
    with_rules(|rules| unsafe {
        let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        rule.SetName(&BSTR::from(name))?;
        rule.SetApplicationName(&BSTR::from(program))?;
        rule.SetDirection(NET_FW_RULE_DIR_OUT)?;
        rule.SetAction(NET_FW_ACTION_BLOCK)?;
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetEnabled(VARIANT_TRUE)?;
        rules.Add(&rule)
    })
}

/// Remove every rule with one of these names (an app with several program files has several).
pub fn unblock(names: &[String]) -> std::result::Result<(), String> {
    with_rules(|rules| unsafe {
        for name in names {
            let name = BSTR::from(name.as_str());
            for _ in 0..64 {
                if rules.Item(&name).is_err() {
                    break; // none left
                }
                rules.Remove(&name)?;
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total() -> i32 {
        with_rules(|rules| unsafe { rules.Count() }).unwrap()
    }

    #[test]
    fn can_look_for_a_rule() {
        assert!(total() > 0);
        unblock(&["RigWarden no such rule".into()]).unwrap();
    }

    #[test]
    #[ignore = "changes the firewall: run elevated, on purpose"]
    fn round_trip() {
        let name = "RigWarden test block".to_string();
        let before = total();
        block(&name, r"C:\rigwarden-test\one.exe").unwrap();
        block(&name, r"C:\rigwarden-test\two.exe").unwrap();
        // the way RamCapper and RigWarden 2.0.0 made them
        let made = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command"])
            .arg(format!("New-NetFirewallRule -Name RigWarden-test-old -DisplayName '{name}' -Program C:\\rigwarden-test\\three.exe -Direction Outbound -Action Block"))
            .output()
            .unwrap();
        assert!(made.status.success() && total() == before + 3, "rules were not added");
        unblock(&[name]).unwrap();
        assert_eq!(total(), before, "rules were left behind");
    }
}
