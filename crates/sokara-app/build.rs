fn main() {
    // build stamp
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    println!("cargo:rustc-env=SOKARA_BUILD_UNIX={now}");

    // Format human-readable build timestamp (e.g. "07 Nov 11:20") in UTC without external crates
    let build_time = {
        let secs = now;
        let days = secs / 86400;
        let rem_secs = secs % 86400;
        let hours = rem_secs / 3600;
        let minutes = (rem_secs % 3600) / 60;
        let mut y = 1970;
        let mut d = days;
        loop {
            let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
            let y_days = if leap { 366 } else { 365 };
            if d < y_days {
                break;
            }
            d -= y_days;
            y += 1;
        }
        let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
        let m_days = [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ];
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let mut m = 0;
        while m < 12 && d >= m_days[m] {
            d -= m_days[m];
            m += 1;
        }
        format!(
            "{:02} {} {:02}:{:02}",
            d + 1,
            months[m.min(11)],
            hours,
            minutes
        )
    };
    println!("cargo:rustc-env=SOKARA_BUILD_TIME={build_time}");
    let hash = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "nogit".into());
    println!("cargo:rustc-env=SOKARA_GIT_HASH={hash}");
    println!("cargo:rerun-if-changed=assets/icon/sokara.ico");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon/sokara.ico")
            .set("FileDescription", "Sokara Audio Hub")
            .set("ProductName", "Sokara Audio Hub")
            .set("CompanyName", "Sokara")
            .set("OriginalFilename", "SokaraAudioHub.exe")
            .set("InternalName", "SokaraAudioHub")
            .set("LegalCopyright", "© 2026 Sokara")
            .set_manifest(include_str!("assets/app.manifest"));
        res.compile().expect("failed to embed Windows resources");
    }
}
