//! "What is slowing me down": the busiest programs right now, by processor and by memory. Processes with the same
//! name are added up, so a browser's many helper processes count as one program.

/// One program's share of the machine.
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub name: String,
    /// Percent of the whole machine (all cores), 0–100.
    pub cpu: f32,
    /// Resident memory in bytes.
    pub mem: u64,
    /// How many processes it runs.
    pub count: u32,
}

/// The programs running now, busiest processor first.
pub fn sample() -> Vec<Usage> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f32;
    #[cfg(unix)]
    {
        // shortcut: Linux's ps gives each process's average over its whole life, not the last seconds; read
        // /proc twice a second apart if that misleads users.
        parse_ps(&crate::hardware::run("ps", &["axo", "pcpu=,rss=,comm="]), cores)
    }
    #[cfg(windows)]
    {
        let script = "Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $_.Name -ne '_Total' -and $_.Name -ne 'Idle' } | Select-Object Name,PercentProcessorTime,WorkingSetPrivate | ConvertTo-Json -Compress";
        parse_windows(&crate::hardware::run("powershell", &["-NoProfile", "-NonInteractive", "-Command", script]), cores)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = cores;
        Vec::new()
    }
}

/// `ps axo pcpu=,rss=,comm=` lines: percent of one core, KB, name or path.
#[allow(dead_code)]
fn parse_ps(text: &str, cores: f32) -> Vec<Usage> {
    let rows = text.lines().filter_map(|line| {
        let mut parts = line.split_whitespace();
        let cpu: f32 = parts.next()?.replace(',', ".").parse().ok()?;
        let kb: u64 = parts.next()?.parse().ok()?;
        let comm = parts.collect::<Vec<_>>().join(" ");
        Some((program_name(&comm), cpu / cores, kb * 1024))
    });
    add_up(rows)
}

/// The program a process belongs to: the app bundle's name on macOS ("Google Chrome" for its helpers too),
/// otherwise the file name.
fn program_name(comm: &str) -> String {
    if let Some(i) = comm.find(".app/") {
        return comm[..i].rsplit('/').next().unwrap_or(comm).to_string();
    }
    comm.rsplit(['/', '\\']).next().unwrap_or(comm).to_string()
}

#[allow(dead_code)]
fn parse_windows(text: &str, cores: f32) -> Vec<Usage> {
    let v: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    let list = match v {
        serde_json::Value::Array(a) => a,
        one @ serde_json::Value::Object(_) => vec![one],
        _ => Vec::new(),
    };
    let rows = list.into_iter().filter_map(|p| {
        let name = p["Name"].as_str()?;
        // Windows numbers processes of one program "chrome#1", "chrome#2", …
        let name = name.split('#').next().unwrap_or(name).to_string();
        Some((name, p["PercentProcessorTime"].as_f64().unwrap_or(0.0) as f32 / cores, p["WorkingSetPrivate"].as_u64().unwrap_or(0)))
    });
    add_up(rows)
}

fn add_up(rows: impl Iterator<Item = (String, f32, u64)>) -> Vec<Usage> {
    let mut by_name: std::collections::HashMap<String, Usage> = std::collections::HashMap::new();
    for (name, cpu, mem) in rows {
        let u = by_name.entry(name.clone()).or_insert(Usage { name, cpu: 0.0, mem: 0, count: 0 });
        u.cpu += cpu;
        u.mem += mem;
        u.count += 1;
    }
    let mut list: Vec<Usage> = by_name.into_values().map(|u| Usage { cpu: u.cpu.min(100.0), ..u }).collect();
    list.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then_with(|| b.mem.cmp(&a.mem)));
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_up_processes_per_program() {
        let ps = " 50.0 1000 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n 30.0 2000 /Applications/Google Chrome.app/Contents/Frameworks/x.framework/Helpers/Google Chrome Helper (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)\n  4,0  500 /usr/sbin/cfprefsd\nbad line\n";
        let list = parse_ps(ps, 2.0);
        assert_eq!(list[0], Usage { name: "Google Chrome".into(), cpu: 40.0, mem: 3000 * 1024, count: 2 });
        assert_eq!(list[1].name, "cfprefsd");
        assert_eq!(list[1].cpu, 2.0);
        let win = r#"[{"Name":"chrome","PercentProcessorTime":20,"WorkingSetPrivate":100},{"Name":"chrome#1","PercentProcessorTime":10,"WorkingSetPrivate":50}]"#;
        assert_eq!(parse_windows(win, 1.0), [Usage { name: "chrome".into(), cpu: 30.0, mem: 150, count: 2 }]);
        assert_eq!(parse_windows(r#"{"Name":"one","PercentProcessorTime":1,"WorkingSetPrivate":1}"#, 1.0).len(), 1);
    }
}
