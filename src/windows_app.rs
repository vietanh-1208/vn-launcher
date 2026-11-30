use std::path::Path;
#[cfg(windows)]
use std::fs;
use std::path::PathBuf;
#[cfg(windows)]
use std::process::Command;
#[cfg(windows)]
use std::thread;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebView2Status {
    Ready,
    MissingLoaderDll { expected_path: PathBuf },
    MissingRuntime,
}

#[allow(dead_code)]
pub fn check_webview2_loader_dll_at(exe_dir: &Path) -> Result<PathBuf, PathBuf> {
    let dll = exe_dir.join("WebView2Loader.dll");
    if dll.is_file() {
        Ok(dll)
    } else {
        Err(dll)
    }
}

#[cfg(windows)]
pub fn is_webview2_runtime_installed() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let keys = [
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        r"HKLM\SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
        r"HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}",
    ];
    for key in keys {
        if let Ok(out) = Command::new("reg")
            .args(["query", key, "/v", "pv"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout);
                if s.contains("pv") && !s.contains("0.0.0.0") {
                    return true;
                }
            }
        }
    }
    if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
        let app_dir = PathBuf::from(pf86).join("Microsoft").join("EdgeWebView").join("Application");
        if app_dir.is_dir() {
            return true;
        }
    }
    false
}

#[cfg(not(windows))]
pub fn is_webview2_runtime_installed() -> bool {
    false
}

/// Probes WebView2 readiness by separating `WebView2Loader.dll` presence next to `exe_dir`
/// from system `Microsoft Edge WebView2 Runtime` installation.
#[allow(dead_code)]
pub fn probe_webview2_status_for_dir(exe_dir: &Path) -> WebView2Status {
    if let Err(expected_path) = check_webview2_loader_dll_at(exe_dir) {
        return WebView2Status::MissingLoaderDll { expected_path };
    }
    if !is_webview2_runtime_installed() {
        return WebView2Status::MissingRuntime;
    }
    WebView2Status::Ready
}

#[cfg(windows)]
pub fn probe_current_webview2_status() -> WebView2Status {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    probe_webview2_status_for_dir(&exe_dir)
}

#[allow(dead_code)]
pub fn installed_app_exe_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Programs")
        .join("VN Launcher")
        .join("VN Launcher.exe")
}

#[allow(dead_code)]
pub fn start_menu_shortcut_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("VN Launcher.lnk")
}

/// Automatically installs VN Launcher into `%LOCALAPPDATA%\Programs\VN Launcher\VN Launcher.exe`,
/// creates Start Menu & Desktop shortcuts, and registers in Windows Installed Apps & App Paths.
#[cfg(windows)]
pub fn install_windows_app(app_version: &str, force_shortcuts: bool) {
    let Ok(cur_exe) = std::env::current_exe() else { return };
    let target_exe = installed_app_exe_path();
    let Some(target_dir) = target_exe.parent() else { return };
    let _ = fs::create_dir_all(target_dir);

    if cur_exe != target_exe {
        let should_copy = match (fs::metadata(&cur_exe), fs::metadata(&target_exe)) {
            (Ok(src_m), Ok(dst_m)) => src_m.len() != dst_m.len() || force_shortcuts,
            (Ok(_), Err(_)) => true,
            _ => false,
        };
        if should_copy {
            let _ = fs::copy(&cur_exe, &target_exe);
        }
        if let Some(cur_dir) = cur_exe.parent() {
            let src_dll = cur_dir.join("WebView2Loader.dll");
            let dst_dll = target_dir.join("WebView2Loader.dll");
            if src_dll.exists() && (!dst_dll.exists() || should_copy) {
                let _ = fs::copy(&src_dll, &dst_dll);
            }
        }
    }

    let start_lnk = start_menu_shortcut_path();
    if !force_shortcuts && start_lnk.exists() {
        return;
    }

    let exe_str = target_exe.to_string_lossy().to_string();
    let dir_str = target_dir.to_string_lossy().to_string();
    let start_str = start_lnk.to_string_lossy().to_string();
    let ver_str = app_version.to_string();
    let pub_str = crate::branding::author_name();

    thread::spawn(move || {
        let ps_script = format!(
            r#"$exe = '{exe}'; $dir = '{dir}'; $startLnk = '{start}'; $ver = '{ver}'; $pub = '{pub_name}';
$deskLnk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'VN Launcher.lnk';
$wsh = New-Object -ComObject WScript.Shell;
foreach ($lnkPath in @($startLnk, $deskLnk)) {{
    $sc = $wsh.CreateShortcut($lnkPath);
    $sc.TargetPath = $exe;
    $sc.WorkingDirectory = $dir;
    $sc.IconLocation = "$exe,0";
    $sc.Description = 'VN Launcher - Minecraft: Java Edition Launcher';
    $sc.Save();
}}
$uninst = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\VNLauncher';
New-Item -Path $uninst -Force | Out-Null;
Set-ItemProperty -Path $uninst -Name 'DisplayName' -Value 'VN Launcher';
Set-ItemProperty -Path $uninst -Name 'DisplayIcon' -Value "$exe,0";
Set-ItemProperty -Path $uninst -Name 'DisplayVersion' -Value $ver;
Set-ItemProperty -Path $uninst -Name 'Publisher' -Value $pub;
Set-ItemProperty -Path $uninst -Name 'InstallLocation' -Value $dir;
Set-ItemProperty -Path $uninst -Name 'UninstallString' -Value "`"$exe`" --uninstall";
Set-ItemProperty -Path $uninst -Name 'NoModify' -Value 1 -Type DWord;
Set-ItemProperty -Path $uninst -Name 'NoRepair' -Value 1 -Type DWord;
foreach ($ap in @('VN Launcher.exe','vn-launcher.exe')) {{
    $apKey = "HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\$ap";
    New-Item -Path $apKey -Force | Out-Null;
    Set-ItemProperty -Path $apKey -Name '(Default)' -Value $exe;
    Set-ItemProperty -Path $apKey -Name 'Path' -Value $dir;
}}"#,
            exe = exe_str.replace('\'', "''"),
            dir = dir_str.replace('\'', "''"),
            start = start_str.replace('\'', "''"),
            ver = ver_str.replace('\'', "''"),
            pub_name = pub_str.replace('\'', "''"),
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let _ = cmd.status();
    });
}

#[cfg(not(windows))]
pub fn install_windows_app(_app_version: &str, _force_shortcuts: bool) {}

#[cfg(windows)]
pub fn uninstall_windows_app() {
    let start_lnk = start_menu_shortcut_path();
    let _ = fs::remove_file(start_lnk);
    let ps_script = r#"
$deskLnk = Join-Path ([Environment]::GetFolderPath('Desktop')) 'VN Launcher.lnk';
if (Test-Path $deskLnk) { Remove-Item $deskLnk -Force -ErrorAction SilentlyContinue }
Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\VNLauncher' -Recurse -Force -ErrorAction SilentlyContinue;
Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\VN Launcher.exe' -Recurse -Force -ErrorAction SilentlyContinue;
Remove-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\vn-launcher.exe' -Recurse -Force -ErrorAction SilentlyContinue;
"#;
    let mut cmd = Command::new("powershell");
    cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", ps_script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let _ = cmd.status();
}

#[cfg(not(windows))]
pub fn uninstall_windows_app() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_webview2_loader_dll_detection_separates_missing_dll() {
        let dir = std::env::temp_dir().join(format!("vn_wv2_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        match probe_webview2_status_for_dir(&dir) {
            WebView2Status::MissingLoaderDll { expected_path } => {
                assert!(expected_path.ends_with("WebView2Loader.dll"));
            }
            other => panic!("Expected MissingLoaderDll when DLL is absent, got {:?}", other),
        }

        std::fs::write(dir.join("WebView2Loader.dll"), b"stub").unwrap();
        let after = probe_webview2_status_for_dir(&dir);
        assert!(
            matches!(after, WebView2Status::Ready | WebView2Status::MissingRuntime),
            "Once WebView2Loader.dll exists, check must report Ready or MissingRuntime (not MissingLoaderDll)"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
