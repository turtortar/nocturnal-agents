//! nocturnal-agents-ctl: local-only inspection and repair tool. See help.rs.

mod help;

use nocturnal_core::agents::{AgentKind, Context, agent_tree};
use nocturnal_core::changes::{
    GPU_KEY, KnownExes, LIDACTION, PERFBOOSTMODE, PROCTHROTTLEMAX, PROCTHROTTLEMAX1, Report, STANDBYIDLE, SUB_BUTTONS, SUB_PROCESSOR, SUB_SLEEP,
    apply, restore, restore_force,
};
use nocturnal_core::checks::{gather, problems};
use nocturnal_core::store::{JOURNAL_SCHEMA, JournalState, Store, load_journal, read_journal_file};
use nocturnal_core::sys::{RealSystem, System};
use nocturnal_core::{colab, procs, sensors, watchdog};
use serde_json::{Value, json};
use std::io::{BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

const JSON_SCHEMA: u32 = 1;

#[derive(Default)]
struct Opts {
    json: bool,
    yes: bool,
    dry_run: bool,
    force: bool,
    quiet: bool,
    with_load: bool,
    markdown: bool,
    detach: bool,
    help: bool,
    by: Option<String>,
    limit: Option<usize>,
    parent: Option<u32>,
    parent_created: Option<u64>,
    run_id: Option<String>,
    user_sid: Option<String>,
    unsafe_ok: bool,
    level: Option<String>,
    since: Option<String>,
    session: Option<String>,
    all: bool,
    words: Vec<String>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| it.next().cloned().ok_or(format!("{flag} needs a value"));
        match a.as_str() {
            "--json" => o.json = true,
            "--yes" | "-y" => o.yes = true,
            "--dry-run" => o.dry_run = true,
            "--force" => o.force = true,
            "--quiet" => o.quiet = true,
            "--with-load" => o.with_load = true,
            "--markdown" => o.markdown = true,
            "--detach" => o.detach = true,
            "-h" | "--help" => o.help = true,
            "--by" => o.by = Some(value("--by")?),
            "--limit" => o.limit = Some(value("--limit")?.parse().map_err(|_| "--limit needs a number")?),
            "--parent" => o.parent = Some(value("--parent")?.parse().map_err(|_| "--parent needs a PID")?),
            "--parent-created" => o.parent_created = Some(value("--parent-created")?.parse().map_err(|_| "--parent-created needs a number")?),
            "--run-id" => o.run_id = Some(value("--run-id")?),
            "--user-sid" => o.user_sid = Some(value("--user-sid")?),
            "--unsafe" => o.unsafe_ok = true,
            "--level" => o.level = Some(value("--level")?),
            "--since" => o.since = Some(value("--since")?),
            "--session" => o.session = Some(value("--session")?),
            "--all" => o.all = true,
            s if s.starts_with('-') => return Err(format!("unknown option {s}")),
            s => o.words.push(s.to_string()),
        }
    }
    Ok(o)
}

struct Out {
    code: i32,
    error_code: Option<&'static str>,
    data: Value,
    human: String,
}

fn ok(data: Value, human: String) -> Out {
    Out { code: 0, error_code: None, data, human }
}
fn fail(code: i32, error_code: &'static str, msg: String) -> Out {
    Out { code, error_code: Some(error_code), data: json!({ "message": msg }), human: msg }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn run(args: &[String]) -> i32 {
    let o = match parse(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: {e}\nRun `nocturnal-agents-ctl help` for usage.");
            return 2;
        }
    };
    let words: Vec<&str> = o.words.iter().map(String::as_str).collect();
    if o.help || words.first() == Some(&"help") {
        let topic = if o.help { words.first() } else { words.get(1) };
        if o.markdown {
            print!("{}", help::markdown(cfg!(windows)));
        } else {
            match topic.and_then(|t| help::command(t)) {
                Some(h) => println!("{h}"),
                None if topic.is_none() => print!("{}", help::overview()),
                None => {
                    eprintln!("no help for {:?}", topic.unwrap_or(&""));
                    return 2;
                }
            }
        }
        return 0;
    }
    let (name, out) = match words.as_slice() {
        ["status"] => ("status", with_store(|s| status(s, false))),
        ["doctor"] => ("doctor", with_store(|s| status(s, true))),
        ["restore"] => ("restore", with_store(|s| cmd_restore(s, &o))),
        ["journal", "show"] => ("journal show", with_store(journal_show)),
        ["self-test"] => ("self-test", with_store(|s| self_test(s, &o))),
        ["agents", "list"] => ("agents list", agents_list()),
        ["agents", "show", who] => ("agents show", with_store(|s| agents_show(s, who))),
        ["agents", "kill", pid] => ("agents kill", with_store(|s| agents_kill(s, &o, pid))),
        ["resources", "top"] => ("resources top", resources_top(&o)),
        ["colab", "sessions"] => ("colab sessions", with_store(colab_sessions)),
        ["power", "keep-awake", mode] => ("power keep-awake", with_store(|s| keep_awake(s, &o, mode))),
        ["power", "screen-off"] => ("power screen-off", screen_off(&o)),
        ["thermal", "status"] => ("thermal status", with_store(thermal_status)),
        ["config", "list"] => ("config list", with_store(config_list)),
        ["config", "get", key] => ("config get", with_store(|s| config_get(s, key))),
        ["config", "set", key, value] => ("config set", with_store(|s| config_set(s, &o, key, Some(value)))),
        ["config", "reset", key] => ("config reset", with_store(|s| config_set(s, &o, key, None))),
        ["logs", "tail"] => ("logs tail", with_store(|s| logs_tail(s, &o))),
        ["logs", "prune"] => ("logs prune", with_store(|s| logs_prune(s, &o))),
        ["diagnostics", "bundle"] => ("diagnostics bundle", with_store(diagnostics_bundle)),
        ["version"] => ("version", version()),
        ["watchdog"] => ("watchdog", with_store(|s| cmd_watchdog(s, &o))),
        ["elevated-net"] => ("elevated-net", with_store(|s| elevated_net(s, &o))),
        [] => {
            eprint!("{}", help::overview());
            return 2;
        }
        _ => {
            eprintln!("error: unknown command {:?}\nRun `nocturnal-agents-ctl help` for usage.", o.words.join(" "));
            return 2;
        }
    };
    if o.json {
        let env = json!({ "schema_version": JSON_SCHEMA, "command": name, "ok": out.code == 0, "exit_code": out.code, "error_code": out.error_code, "data": out.data });
        println!("{}", serde_json::to_string_pretty(&env).unwrap_or_default());
    } else if out.code == 0 {
        if !o.quiet {
            println!("{}", out.human);
        }
    } else if out.code == 1 && out.error_code.is_none() {
        println!("{}", out.human); // "problem found" reports are normal output
    } else {
        eprintln!("{}", out.human);
    }
    out.code
}

fn with_store(f: impl FnOnce(&Store) -> Out) -> Out {
    match Store::default_location() {
        Ok(s) => f(&s),
        Err(e) => fail(1, "NO_DATA_FOLDER", e),
    }
}

fn known_exes() -> KnownExes {
    KnownExes::for_this_install()
}

// ------------------------------------------------------------------ status / doctor

fn status(store: &Store, doctor: bool) -> Out {
    let sys = RealSystem;
    let snap = match gather(&sys, store, &known_exes()) {
        Ok(s) => s,
        Err(e) => return fail(1, "CHECK_FAILED", format!("could not read the {} state: {e}", if cfg!(windows) { "power/registry" } else { "power and saved settings" })),
    };
    let probs = problems(&snap);
    let mut h = Vec::new();
    if doctor {
        if probs.is_empty() {
            h.push("No problems found.".to_string());
        }
        for p in &probs {
            h.push(format!("[!] {}: {}\n    fix: {}", p.id, p.explanation, p.fix));
        }
        let data = json!({ "problems": probs, "snapshot": snap });
        return Out { code: i32::from(!probs.is_empty()), error_code: None, data, human: h.join("\n") };
    }
    let temp = sensors::cpu_temperature();
    let power = sensors::power_status().ok();
    let adapters = sensors::display_adapters().ok();
    let ac = |v: &nocturnal_core::checks::AcDc| format!("AC {} / battery {}", lid_name(v.ac), lid_name(v.dc));
    h.push(format!("Overall:        {}", if probs.is_empty() { "normal".to_string() } else { format!("{} problem(s), run `doctor`", probs.len()) }));
    h.push(format!("App:            {}", if snap.app_running { "running" } else { "not running" }));
    h.push(format!("Journal:        {}{}", snap.journal, if snap.journal_pending_steps > 0 { format!(" ({} steps pending)", snap.journal_pending_steps) } else { String::new() }));
    h.push(format!("Active plan:    {} ({})", snap.active_plan.name, snap.active_plan.guid));
    if let Some(o) = snap.original_plan {
        h.push(format!("Original plan:  {o}"));
    }
    h.push(format!("Temporary plans: {}", snap.nocturnal_plans.len()));
    h.push(format!("{}{}", if cfg!(windows) { "Lid close:      " } else { "Lid close (plan setting): " }, ac(&snap.lid_action)));
    // The temporary plan alone does not say it: the dark screen and the processor limits use one too.
    let keeping = matches!(load_journal(store), JournalState::Dirty(j) if j.group_active(nocturnal_core::changes::GROUP_KEEP_AWAKE));
    let on_now = keeping && !snap.nocturnal_plans.is_empty() && snap.active_plan.name == nocturnal_core::changes::PLAN_NAME;
    h.push(format!(
        "Keep-awake:     mode {} (saved setting), {} now",
        nocturnal_core::config::load(store).keep_awake.label(),
        if on_now { "ON" } else { "off" }
    ));
    h.push(format!("{} restore entry: {}", if cfg!(windows) { "Logon" } else { "Autostart" }, if snap.logon_restore_entry { "present" } else { "absent" }));
    #[cfg(target_os = "linux")]
    {
        use nocturnal_core::linux_desktop as desktop;
        h.push(format!("Desktop:        {}{}", desktop::name(), desktop::lid_decided_by().map_or(String::new(), |w| format!(". What the lid does is decided by {w}: choose \"do nothing\" there"))));
    }
    if let Some(p) = &power {
        h.push(format!(
            "Power:          {}, battery {}",
            match p.ac_online {
                Some(true) => "plugged in",
                Some(false) => "on battery",
                None => "unknown",
            },
            p.battery_percent.map(|b| format!("{b}%")).unwrap_or("unknown".into())
        ));
    }
    h.push(match &temp {
        Some(t) => format!("CPU temperature: {:.1} C ({}{})", t.celsius, if cfg!(windows) { "ACPI thermal zone " } else { "" }, t.name),
        None => "CPU temperature: unavailable (sensor not readable)".into(),
    });
    if let Some(a) = &adapters {
        h.push(format!("dGPU (NVIDIA):  {}", match (a.nvidia_present, a.nvidia_awake) {
            (false, _) => "off (not present on the bus)",
            (true, Some(true)) => "present, awake",
            (true, Some(false)) => "present, asleep",
            (true, None) => "present",
        }));
    }
    h.push(format!("Watchdog:       {}", match (snap.app_running, snap.watchdog_alive) {
        (false, _) => "not needed (app not running)",
        (true, Some(true)) => "alive",
        (true, Some(false)) => "NOT running",
        (true, None) => "not started yet",
    }));
    #[cfg(windows)]
    let (desktop, lid_decided_by) = ("Windows", None::<String>);
    #[cfg(target_os = "linux")]
    let (desktop, lid_decided_by) = (nocturnal_core::linux_desktop::name(), nocturnal_core::linux_desktop::lid_decided_by());
    let data = json!({
        "desktop": desktop, "lid_decided_by": lid_decided_by,
        "normal": probs.is_empty(), "problems": probs, "snapshot": snap, "keep_awake_mode": nocturnal_core::config::load(store).keep_awake, "keep_awake_on_now": on_now,
        "power": power, "temperature": temp, "temperature_source": sensors::THERMAL_SOURCE,
        "display_adapters": adapters, "elevated": sensors::is_elevated(), "data_folder": store.root,
    });
    Out { code: i32::from(!probs.is_empty()), error_code: None, data, human: h.join("\n") }
}

fn lid_name(v: Option<u32>) -> &'static str {
    match v {
        Some(0) => "do nothing",
        Some(1) => "sleep",
        Some(2) => "hibernate",
        Some(3) => "shut down",
        _ => "unknown",
    }
}

// ------------------------------------------------------------------ restore

fn report_text(r: &Report, done: bool) -> String {
    let mut s = Vec::new();
    if r.actions.is_empty() {
        s.push("Nothing to restore: everything is already normal.".to_string());
    } else {
        s.push(if done { "Restored:" } else { "Would do:" }.to_string());
        s.extend(r.actions.iter().map(|a| format!("  - {a}")));
    }
    s.extend(r.warnings.iter().map(|w| format!("  warning: {w}")));
    s.join("\n")
}

fn cmd_restore(store: &Store, o: &Opts) -> Out {
    let sys = RealSystem;
    let exes = known_exes();
    if sys.app_running() && !o.dry_run && !o.force {
        return fail(
            1,
            "APP_RUNNING",
            "The Nocturnal Agents app is running and owns its changes; it restores them on exit. Close it (or use its \
             Restore button). If it is stuck, end it and run restore again, or use restore --force."
                .into(),
        );
    }
    let go = |dry: bool| {
        if !dry {
            nocturnal_core::task::resume_all(store); // programs paused in the app must not stay frozen
        }
        if o.force { restore_force(&sys, store, &exes, dry) } else { restore(&sys, store, dry) }
    };
    let err = |e: String| {
        if e.starts_with("LOCKED_RETRY") {
            fail(1, "LOCKED_RETRY", e)
        } else if e.contains("restore --force") {
            fail(1, "JOURNAL_CORRUPT", e)
        } else {
            fail(1, "RESTORE_FAILED", e)
        }
    };
    let plan = match go(true) {
        Ok(r) => r,
        Err(e) => return err(e),
    };
    let journal_clean = matches!(load_journal(store), JournalState::Clean(_));
    if o.dry_run || (plan.actions.is_empty() && journal_clean) {
        let note = if sys.app_running() { "\nNote: the Nocturnal Agents app is running." } else { "" };
        return ok(json!({ "dry_run": o.dry_run, "actions": plan.actions, "warnings": plan.warnings }), format!("{}{note}", report_text(&plan, false)));
    }
    if !o.yes {
        let interactive = std::io::stdin().is_terminal() && !o.json;
        if !interactive {
            let mut out = fail(3, "NEEDS_CONFIRMATION", format!("{}\nNothing was changed. Run again with --yes to do this.", report_text(&plan, false)));
            out.data = json!({ "actions": plan.actions, "warnings": plan.warnings, "message": "add --yes" });
            return out;
        }
        print!("{}\nProceed? [y/N] ", report_text(&plan, false));
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let _ = std::io::stdin().lock().read_line(&mut line);
        if !matches!(line.trim(), "y" | "Y" | "yes") {
            return fail(3, "NOT_CONFIRMED", "Cancelled; nothing was changed.".into());
        }
    }
    // Re-check right before acting: the app may have started while the user read the plan.
    if sys.app_running() && !o.force {
        return fail(1, "APP_RUNNING", "The Nocturnal Agents app started meanwhile; nothing was changed.".into());
    }
    match go(false) {
        Ok(r) => {
            // A running app must not re-apply what was just undone.
            if sys.app_running()
                && let Err(e) = nocturnal_core::config::set_keep_awake(store, nocturnal_core::config::KeepAwake::Off)
            {
                nocturnal_core::log::log(store, nocturnal_core::log::Level::Warn, "settings_write_failed", &e);
            }
            ok(json!({ "dry_run": false, "actions": r.actions, "warnings": r.warnings }), report_text(&r, true))
        }
        Err(e) => err(e),
    }
}

fn journal_show(store: &Store) -> Out {
    let (which, j) = match load_journal(store) {
        JournalState::Dirty(j) => ("current (changes active or left over)", j),
        JournalState::Clean(Some(j)) => ("current (all reverted)", j),
        JournalState::Clean(None) => match read_journal_file(&store.last_path()) {
            Ok(j) => ("last completed (nothing active now)", j),
            Err(_) => return ok(json!({ "journal": null }), "No journal: the app has never changed anything.".into()),
        },
        JournalState::Corrupt(e) => return fail(1, "JOURNAL_CORRUPT", format!("journal unreadable: {e}")),
    };
    let mut h = vec![format!("Journal: {which}, run {}", j.run_id)];
    for (i, s) in j.steps.iter().enumerate() {
        h.push(format!("{:>3}. [{:?}] {}", i + 1, s.state, serde_json::to_string(&s.action).unwrap_or_default()));
    }
    ok(json!({ "which": which, "journal": j }), h.join("\n"))
}

// ------------------------------------------------------------------ self-test

fn self_test(store: &Store, o: &Opts) -> Out {
    if o.with_load && !o.yes {
        return fail(3, "NEEDS_CONFIRMATION", "--with-load runs the CPU at full load for 10 s (heat, no setting changes). Add --yes.".into());
    }
    let mut checks: Vec<Value> = Vec::new();
    let mut h = Vec::new();
    let mut required_failed = false;
    let mut add = |name: &str, okay: bool, required: bool, detail: String| {
        required_failed |= required && !okay;
        h.push(format!("[{}] {name}: {detail}", if okay { "ok" } else if required { "FAIL" } else { "warn" }));
        checks.push(json!({ "name": name, "ok": okay, "required": required, "detail": detail }));
    };

    // Temperature: 5 reads, 1 s apart.
    let mut samples = Vec::new();
    for i in 0..5 {
        if i > 0 {
            std::thread::sleep(Duration::from_secs(1));
        }
        if let Some(t) = sensors::cpu_temperature() {
            samples.push(t.celsius);
        }
    }
    let changes = samples.windows(2).filter(|w| (w[0] - w[1]).abs() > 0.05).count();
    match (samples.iter().cloned().reduce(f64::min), samples.iter().cloned().reduce(f64::max)) {
        (Some(lo), Some(hi)) => add(
            "temperature sensor",
            true,
            false,
            format!("{} | {lo:.1}-{hi:.1} C over 5 reads, changed in {changes} of 4 intervals{}", sensors::THERMAL_SOURCE, if changes == 0 { " (idle machines can read flat; try --with-load)" } else { "" }),
        ),
        _ => add("temperature sensor", false, false, if cfg!(windows) { "thermal zone not readable; the governor would use the stand-in model (CPU load, AC/battery)" } else { "temperature sensor not readable; the governor treats the temperature as unknown" }.into()),
    }

    // Power APIs (read-only).
    let sys = RealSystem;
    let power_check = if cfg!(windows) { "power plan API" } else { "power profiles" };
    match sys.active_scheme() {
        Ok(a) => {
            let name = sys.schemes().ok().and_then(|v| v.into_iter().find(|(g, _)| *g == a)).map(|(_, n)| n).unwrap_or_default();
            let rd = |sub, set| {
                let f = |ac| sys.read_setting(a, sub, set, ac).map(|v| v.to_string()).unwrap_or("?".into());
                format!("{}/{}", f(true), f(false))
            };
            add(
                power_check,
                true,
                true,
                if cfg!(windows) { format!(
                    "active {name} ({a}); lid {} | sleep-after s {} | max CPU % {} | P-core max % {} | boost mode {} (AC/battery)",
                    rd(SUB_BUTTONS, LIDACTION),
                    rd(SUB_SLEEP, STANDBYIDLE),
                    rd(SUB_PROCESSOR, PROCTHROTTLEMAX),
                    rd(SUB_PROCESSOR, PROCTHROTTLEMAX1),
                    rd(SUB_PROCESSOR, PERFBOOSTMODE)
                ) } else { format!("active {name} ({a}); plan settings: lid {} | sleep-after s {} | max CPU % {} | boost mode {} (AC/battery)", rd(SUB_BUTTONS, LIDACTION), rd(SUB_SLEEP, STANDBYIDLE), rd(SUB_PROCESSOR, PROCTHROTTLEMAX), rd(SUB_PROCESSOR, PERFBOOSTMODE)) },
            );
        }
        Err(e) => add(power_check, false, true, e),
    }
    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        let intel = Path::new("/sys/devices/system/cpu/intel_pstate/max_perf_pct");
        let mut caps = if intel.exists() { vec![intel.to_path_buf()] } else {
            std::fs::read_dir("/sys/devices/system/cpu/cpufreq").into_iter().flatten().flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("policy") && e.path().join("cpuinfo_max_freq").exists())
                .map(|e| e.path().join("scaling_max_freq")).collect()
        };
        let has_cap = !caps.is_empty();
        if let Some(boost) = ["/sys/devices/system/cpu/intel_pstate/no_turbo", "/sys/devices/system/cpu/cpufreq/boost"].iter().map(Path::new).find(|p| p.exists()) {
            caps.push(boost.to_path_buf());
        }
        let writable = has_cap && caps.iter().all(|p| std::fs::OpenOptions::new().write(true).open(p).is_ok());
        add("CPU caps", writable, false, if writable { "write access available" } else { "no write access, the app uses the power-saver profile. allow-cpu-limits.sh allows it" }.into());
    }
    #[cfg(target_os = "linux")]
    {
        add("desktop", true, false, nocturnal_core::linux_desktop::name());
        add("screen off", true, false, nocturnal_core::screen::way().into());
    }
    match sensors::power_status() {
        Ok(p) => add("AC / battery", true, true, format!("{:?} battery {:?}%", p.ac_online, p.battery_percent)),
        Err(e) => add("AC / battery", false, true, e),
    }
    match sensors::display_adapters() {
        Ok(a) => {
            let smi = match sensors::nvidia_smi_if_present(&a) {
                None => if cfg!(windows) { "dGPU off (not present), nvidia-smi not called" } else { "dGPU not known to be awake, nvidia-smi not called" }.to_string(),
                Some(Ok(s)) => format!("nvidia-smi: {s}"),
                Some(Err(e)) => format!("nvidia-smi failed: {e}"),
            };
            add("display adapters", true, false, format!("{} present; {smi}", a.present.len()));
        }
        Err(e) => add("display adapters", false, false, e),
    }
    let settings_check = if cfg!(windows) { "registry read (HKCU)" } else { "saved settings" };
    match sys.reg_get(GPU_KEY, "probe-value-that-does-not-exist") {
        Ok(_) => add(settings_check, true, true, "readable".into()),
        Err(e) => add(settings_check, false, true, e),
    }
    let process_check = if cfg!(windows) { "kernel process table" } else { "process table (/proc)" };
    match procs::snapshot() {
        Ok(all) => {
            let limited = all.iter().filter(|p| procs::details(p.pid, false, Some(p.created)).limited_access).count();
            add(process_check, true, true, format!("{} processes, {limited} with limited access (still listed)", all.len()));
        }
        Err(e) => add(process_check, false, true, e),
    }
    add("elevation", true, false, if sensors::is_elevated() { "running ELEVATED (not needed)".into() } else { "normal user (as intended)".into() });
    add("data folder", true, false, format!("{} ({})", store.root.display(), if store.root.exists() { "exists" } else { "not created yet" }));

    if o.with_load {
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let end = Instant::now() + Duration::from_secs(10);
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                std::thread::spawn(move || {
                    let mut x = 1.0f64;
                    while Instant::now() < end {
                        x = (x * 1.000_001).sqrt() + 1.0;
                    }
                    x
                })
            })
            .collect();
        let mut peak: Option<f64> = None;
        while Instant::now() < end {
            if let Some(t) = sensors::cpu_temperature() {
                peak = Some(peak.map_or(t.celsius, |p| p.max(t.celsius)));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        for w in workers {
            let _ = w.join();
        }
        let after = sensors::cpu_temperature().map(|t| t.celsius);
        match peak {
            Some(p) => add("load test (10 s, all cores)", true, false, format!("peak {p:.1} C, {} right after", after.map_or("unreadable".into(), |a| format!("{a:.1} C")))),
            None => add("load test (10 s, all cores)", false, false, "no temperature could be read during the load".into()),
        }
    }
    Out { code: i32::from(required_failed), error_code: None, data: json!({ "checks": checks }), human: h.join("\n") }
}

// ------------------------------------------------------------------ monitors

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1_048_576.0)
}

fn agents_list() -> Out {
    let all = match procs::snapshot() {
        Ok(a) => a,
        Err(e) => return fail(1, "PROCESS_TABLE", e),
    };
    let rows = agent_tree(&all, &Context::from_env());
    let mut h = Vec::new();
    if rows.is_empty() {
        h.push("No Claude Code, Antigravity, Codex, OpenCode or Colab processes are running.".to_string());
    }
    for r in &rows {
        let mut extra = String::new();
        if let Some(s) = &r.claude_session {
            extra = format!(" status={} cwd={}", s.status.as_deref().unwrap_or("?"), s.cwd.as_deref().unwrap_or("?"));
        }
        let cmd = r.details.cmdline.as_deref().map(|c| if c.chars().count() > 110 { format!("{}...", c.chars().take(110).collect::<String>()) } else { c.to_string() });
        h.push(format!(
            "{}{} {} [{:?}/{:?}] cpu {:.1}s mem {}{}{}",
            "  ".repeat(r.depth),
            r.pid,
            r.name,
            r.kind,
            r.role,
            r.cpu_time_s,
            mb(r.private_bytes),
            extra,
            cmd.map(|c| format!("\n{}    {c}", "  ".repeat(r.depth))).unwrap_or_default()
        ));
    }
    h.push("Command lines are shown with prompts and credentials hidden. `agents show <pid>` tells what one agent does.".into());
    ok(json!({ "agents": rows }), h.join("\n"))
}

fn resources_top(o: &Opts) -> Out {
    let by = o.by.as_deref().unwrap_or("cpu");
    if !matches!(by, "cpu" | "mem" | "gpu0" | "gpu1" | "vram" | "disk" | "net") {
        return fail(2, "INVALID_USAGE", format!("--by must be cpu, mem, gpu0, gpu1, vram, disk or net (got {by})"));
    }
    // Same collector as the app's resource page; rates need two samples one second apart.
    let mut sampler = nocturnal_core::resources::Sampler::new();
    if let Err(e) = sampler.sample() {
        return fail(1, "PROCESS_TABLE", e);
    }
    std::thread::sleep(Duration::from_secs(1));
    let s = match sampler.sample() {
        Ok(s) => s,
        Err(e) => return fail(1, "PROCESS_TABLE", e),
    };
    let all = procs::snapshot().unwrap_or_default();
    let tags: std::collections::HashMap<u32, AgentKind> = agent_tree(&all, &Context::from_env()).into_iter().map(|r| (r.pid, r.kind)).collect();
    let key = |r: &nocturnal_core::resources::ProcRow| match by {
        "cpu" => r.cpu_pct,
        "mem" => r.private_bytes as f64,
        "gpu0" => r.gpu_pct[0],
        "gpu1" => r.gpu_pct[1],
        "vram" => r.vram as f64,
        "disk" => r.io_bps,
        _ => f64::from(r.net_conns),
    };
    let mut rows: Vec<&nocturnal_core::resources::ProcRow> = s.procs.iter().collect();
    rows.sort_by(|a, b| key(b).total_cmp(&key(a)));
    let total = rows.len();
    rows.truncate(o.limit.unwrap_or(25));
    let t = &s.totals;
    let gpu = |i: usize| match &t.gpu[i] {
        Some((n, u)) => format!("{n} {u:.0} %"),
        None => "off (not present)".into(),
    };
    let mut h = vec![
        format!("CPU {:.0} %   Memory {} of {}   GPU 0 {}   GPU 1 {}   Disk {:.0} KB/s   Connections {}", t.cpu_pct, mb(t.mem_used), mb(t.mem_total), gpu(0), gpu(1), t.disk_bps / 1024.0, t.net_conns),
        format!("{:>7} {:<28} {:>6} {:>11} {:>6} {:>6} {:>9} {:>12} {:>5}  notes", "PID", "NAME", "CPU %", "PRIVATE", "GPU0", "GPU1", "VRAM", "I/O per s", "NET"),
    ];
    let mut json_rows = Vec::new();
    for r in &rows {
        let limited = procs::details(r.pid, false, Some(r.created)).limited_access;
        let mut notes = Vec::new();
        if limited {
            notes.push("limited access".to_string());
        }
        if let Some(k) = tags.get(&r.pid) {
            notes.push(format!("agent: {}", serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()));
        }
        h.push(format!(
            "{:>7} {:<28} {:>6.1} {:>11} {:>6.0} {:>6.0} {:>9} {:>12} {:>5}  {}",
            r.pid,
            r.name.chars().take(28).collect::<String>(),
            r.cpu_pct,
            mb(r.private_bytes),
            r.gpu_pct[0],
            r.gpu_pct[1],
            mb(r.vram),
            format!("{:.0} KB", r.io_bps / 1024.0),
            r.net_conns,
            notes.join(", ")
        ));
        let mut v = serde_json::to_value(r).unwrap_or_default();
        v["limited_access"] = json!(limited);
        v["agent"] = json!(tags.get(&r.pid));
        json_rows.push(v);
    }
    h.push(format!(
        "{} of {total} processes. I/O = all file and device I/O, not only physical disk. NET = {}. Nothing is hidden; a process that hides from the kernel itself (rootkit) cannot be seen by any normal app.",
        rows.len(), if cfg!(windows) { "TCP/UDP endpoints (bytes per process need elevated mode)" } else { "TCP/UDP endpoints for programs this user can inspect" }
    ));
    ok(json!({ "by": by, "totals": t, "total_processes": total, "processes": json_rows }), h.join("\n"))
}

/// The agent row for a PID or a session id.
fn find_agent(who: &str) -> Result<(nocturnal_core::agents::AgentRow, u64), Out> {
    let all = procs::snapshot().map_err(|e| fail(1, "PROCESS_TABLE", e))?;
    let rows = agent_tree(&all, &Context::from_env());
    let row = match who.parse::<u32>() {
        Ok(pid) => rows.into_iter().find(|r| r.pid == pid),
        Err(_) => rows.into_iter().find(|r| r.claude_session.as_ref().and_then(|s| s.session_id.as_deref()) == Some(who)),
    };
    let Some(row) = row else {
        return Err(fail(1, "NOT_AN_AGENT", format!("{who} is not a running Claude Code / Antigravity / Codex / OpenCode / Colab process or session (see agents list)")));
    };
    let created = all.iter().find(|p| p.pid == row.pid).map(|p| p.created).unwrap_or_default();
    Ok((row, created))
}

fn agents_show(store: &Store, who: &str) -> Out {
    let (row, created) = match find_agent(who) {
        Ok(x) => x,
        Err(o) => return o,
    };
    let home = nocturnal_core::util::home();
    let raw = procs::details(row.pid, true, Some(created)).cmdline;
    let found = nocturnal_core::transcripts::transcript_for(&home, &row, raw.as_deref());
    let steps = found.as_ref().map(|(p, _)| nocturnal_core::transcripts::steps_of(p, row.kind)).unwrap_or_default();
    let context = found.as_ref().and_then(|(p, _)| nocturnal_core::transcripts::context_of(p, row.kind));
    let windows = nocturnal_core::config::load(store).context_windows;
    let mut h = vec![format!("{} (pid {}) {:?}/{:?}", row.name, row.pid, row.kind, row.role)];
    if let Some(c) = &row.details.cmdline {
        h.push(format!("command line (prompts and secrets hidden): {c}"));
    }
    if let Some(s) = &row.claude_session {
        h.push(format!("session {} status {} folder {}", s.session_id.as_deref().unwrap_or("?"), s.status.as_deref().unwrap_or("?"), s.cwd.as_deref().unwrap_or("?")));
    }
    if let Some(c) = &context {
        h.push(format!("context: {}", c.label(&windows)));
    }
    match &found {
        Some((_, probable)) => h.push(format!("recent activity ({} steps{}; prompts and tool outputs are never shown):", steps.len(), if *probable { ", probable match" } else { "" })),
        None => h.push("This agent writes no readable log; only process-level information is available.".into()),
    }
    let mut js = Vec::new();
    for s in &steps {
        h.push(format!("  {}  {:<12} {:<14} {:<8} {}", s.time.get(11..19).unwrap_or(&s.time), s.kind, s.tool.as_deref().unwrap_or(""), s.status, s.text));
        js.push(json!({ "time": s.time, "kind": s.kind, "tool": s.tool, "status": s.status, "text": s.text }));
    }
    ok(json!({ "agent": row, "transcript_found": found.is_some(), "probable": found.as_ref().map(|f| f.1),
        "context": context.as_ref().map(|c| json!({ "tokens": c.tokens, "model": c.model, "estimate": c.estimate, "window": c.window(&windows), "label": c.label(&windows) })), "steps": js }), h.join("
"))
}

fn agents_kill(store: &Store, o: &Opts, pid: &str) -> Out {
    use nocturnal_core::log::{Level, log};
    let Ok(_) = pid.parse::<u32>() else { return fail(2, "INVALID_USAGE", "agents kill needs a PID".into()) };
    let (row, created) = match find_agent(pid) {
        Ok(x) => x,
        Err(o) => return o,
    };
    if row.shared {
        return fail(1, "REFUSED", "Not allowed: this process runs several sessions, and all of them would end. End the session in its own program.".into());
    }
    if let Some(why) = procs::kill_refusal(row.pid, &row.name) {
        return fail(1, "REFUSED", format!("Not allowed: {why}."));
    }
    let plan = format!("Would end {} (pid {}). Anything it has not saved is lost; its own sub-processes may keep running.", row.name, row.pid);
    if o.dry_run {
        return ok(json!({ "dry_run": true, "pid": row.pid, "name": row.name }), plan);
    }
    if let Some(stop) = confirm(o, &plan) {
        return stop;
    }
    match procs::kill(row.pid, created, &row.name) {
        Ok(()) => {
            log(store, Level::Audit, "process_ended", &format!("{} pid {} (ctl agents kill)", row.name, row.pid));
            ok(json!({ "ended": row.pid }), format!("Ended {} (pid {}).", row.name, row.pid))
        }
        Err(e) => fail(1, "KILL_FAILED", format!("Not ended: {e}")),
    }
}

fn colab_sessions(store: &Store) -> Out {
    let live = nocturnal_core::config::load(store).colab_live_check;
    let local = colab::local_commands(&procs::snapshot().unwrap_or_default());
    match colab::sessions(&colab::state_dir(&nocturnal_core::util::home()), &local, false, false) {
        Ok(s) => {
            let mut h: Vec<String> = s
                .iter()
                .map(|c| {
                    format!(
                        "{} [{}] {} | last run {} at {} | activity: {}{}",
                        c.name,
                        c.state,
                        c.hardware,
                        c.last_execution.as_deref().unwrap_or("-"),
                        c.last_execution_at.as_deref().unwrap_or("-"),
                        if c.counts_as_activity { "yes" } else { "no" },
                        c.last_event.as_ref().map(|e| format!(" | last event {e}")).unwrap_or_default()
                    )
                })
                .collect();
            if s.is_empty() {
                h.push("No Colab sessions known (or the Colab CLI is not set up).".into());
            }
            h.push(format!(
                "{} local colab process(es). The app's online check is {}; this command never goes online, so a session that is only connected shows as \"connected?\".",
                local.len(),
                if live { "on (used in Auto mode)" } else { "off" }
            ));
            ok(json!({ "sessions": s, "local_colab_processes": local.len(), "live_check": live }), h.join("\n"))
        }
        Err(e) => fail(1, "COLAB_UNAVAILABLE", format!("Colab: unavailable ({e})")),
    }
}

// ------------------------------------------------------------------ keep-awake


/// Ask before a change: `None` = go ahead, `Some(out)` = stop with that answer.
fn confirm(o: &Opts, plan_text: &str) -> Option<Out> {
    if o.yes {
        return None;
    }
    if !std::io::stdin().is_terminal() || o.json {
        return Some(fail(3, "NEEDS_CONFIRMATION", format!("{plan_text}\nNothing was changed. Run again with --yes to do this.")));
    }
    print!("{plan_text}\nProceed? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().lock().read_line(&mut line);
    (!matches!(line.trim(), "y" | "Y" | "yes")).then(|| fail(3, "NOT_CONFIRMED", "Cancelled; nothing was changed.".into()))
}

fn keep_awake(store: &Store, o: &Opts, mode: &str) -> Out {
    use nocturnal_core::config::{KeepAwake, set_keep_awake};
    use nocturnal_core::log::{Level, log};
    let sys = RealSystem;
    let Some(m) = KeepAwake::parse(mode) else {
        return fail(2, "INVALID_USAGE", format!("keep-awake mode must be off, auto or on (got {mode})"));
    };
    // While the app runs it owns the changes: the CLI only sets the mode, the app applies it
    // (journaled) within a few seconds (no sockets or pipes).
    if sys.app_running() || m == KeepAwake::Auto {
        let running = sys.app_running();
        let plan = format!(
            "Would set the keep-awake mode to {}. {}",
            m.label(),
            if running { "The running app applies it within a few seconds." } else { "Auto needs the app: it takes effect when Nocturnal Agents starts." }
        );
        if o.dry_run {
            return ok(json!({ "dry_run": true, "mode": m, "app_running": running }), plan);
        }
        if let Some(stop) = confirm(o, &plan) {
            return stop;
        }
        return match set_keep_awake(store, m) {
            Ok(()) => {
                log(store, Level::Audit, "ctl_keep_awake_mode", m.label());
                ok(json!({ "mode": m, "app_running": running }), format!("Keep-awake mode is now {}.", m.label()))
            }
            Err(e) => fail(1, "SETTINGS_WRITE_FAILED", e),
        };
    }
    if m == KeepAwake::Off {
        let out = cmd_restore(store, o);
        if out.code == 0
            && !o.dry_run
            && let Err(e) = set_keep_awake(store, KeepAwake::Off)
        {
            log(store, Level::Warn, "settings_write_failed", &e);
        }
        return out;
    }
    // Without the app nobody holds a sleep lock: only what the desktop itself can be told works.
    #[cfg(target_os = "linux")]
    let told = |lid, sleep| nocturnal_core::linux_desktop::usable_settings(true, lid, sleep).into_iter().chain(nocturnal_core::linux_desktop::usable_settings(false, lid, sleep)).map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>();
    #[cfg(target_os = "linux")]
    if told(true, true).is_empty() {
        return fail(1, "NEEDS_APP", format!("This desktop ({}) has no setting for it, so only the running app can keep the PC awake. Start Nocturnal Agents, then run this again. Nothing was changed.", nocturnal_core::linux_desktop::name()));
    }
    let exe_dir = std::env::current_exe().ok().and_then(|me| me.parent().map(std::path::Path::to_path_buf)).unwrap_or_default();
    let req = nocturnal_core::changes::keep_awake_request(&exe_dir, format!("ctl-{}", nocturnal_core::util::new_run_id()));
    let active = sys.active_scheme().ok();
    let name = active.and_then(|a| sys.schemes().ok()?.into_iter().find(|(g, _)| *g == a)).map(|(_, n)| n).unwrap_or("?".into());
    #[cfg(windows)]
    let plan = [
        format!(r"add the logon restore entry HKCU\Software\Microsoft\Windows\CurrentVersion\Run\NocturnalAgentsRestore = {}", req.logon_restore_cmd),
        format!("copy the active plan \"{name}\" as a new plan \"Nocturnal Agents\" (your plan itself is not edited)"),
        "in the copy only: lid close = do nothing, sleep after = never (on AC and on battery)".to_string(),
        "activate the copy".to_string(),
    ];
    #[cfg(target_os = "linux")]
    let plan = [
        format!("add the autostart restore entry {}/autostart/NocturnalAgentsRestore.desktop = {}", std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| nocturnal_core::util::home().join(".config")).display(), req.logon_restore_cmd),
        format!("copy the active profile \"{name}\" as a temporary plan \"Nocturnal Agents\""),
        format!("change the desktop's settings: {}", told(true, true).join(", ")),
        "activate the temporary plan; without the app running there is no sleep lock, only these settings".to_string(),
    ];
    #[cfg(windows)]
    let what = "closing the lid does nothing and idle sleep is off";
    #[cfg(target_os = "linux")]
    let what = match (told(true, false).is_empty(), told(false, true).is_empty()) {
        (false, false) => "closing the lid does nothing and the desktop does not sleep when idle",
        (false, true) => "closing the lid does nothing. The desktop may still sleep when idle; the app prevents that too",
        _ => "the desktop does not sleep when idle. The lid still does what it did; the app prevents that too",
    };
    let plan_text = format!("Would do:\n{}", plan.iter().map(|p| format!("  - {p}")).collect::<Vec<_>>().join("\n"));
    if o.dry_run {
        return ok(json!({ "dry_run": true, "actions": plan }), plan_text);
    }
    if let Some(stop) = confirm(o, &plan_text) {
        return stop;
    }
    match apply(&sys, store, &req) {
        Ok(()) => {
            log(store, Level::Audit, "ctl_keep_awake_on", "applied");
            ok(
                json!({ "applied": true, "actions": plan }),
                format!(
                    "Keep-awake is ON: {}.\n\
                     Undo with: nocturnal-agents-ctl power keep-awake off --yes   (same as: restore --yes)\n\
                     Note: without the app running, `doctor` reports these changes as left over; that is expected here.\n\
                     Starting the app undoes this and then follows the app's own keep-awake mode.",
                    what
                ),
            )
        }
        Err(e) => {
            log(store, Level::Error, "ctl_keep_awake_on_failed", &e);
            fail(1, if e.starts_with("LOCKED_RETRY") { "LOCKED_RETRY" } else { "APPLY_FAILED" }, if e.contains("rollback also failed") { format!("Not everything could be changed, and not everything could be undone: {e}\nRun: nocturnal-agents-ctl restore --yes") } else { format!("Nothing is left changed (rolled back): {e}") })
        }
    }
}

/// Monitors off until any input. Nothing is stored or journaled: there is nothing to undo.
fn screen_off(o: &Opts) -> Out {
    if o.dry_run {
        return ok(json!({ "dry_run": true }), "Would turn the screen off; any key or mouse movement turns it back on.".into());
    }
    std::thread::sleep(nocturnal_core::screen::SETTLE); // let the Enter key be released first
    match nocturnal_core::screen::monitor_off() {
        Ok(needed) => {
            if let Some(until_lit) = needed {
                let _ = until_lit.join();
            }
            ok(json!({ "screen_off": true }), "Screen off. Any key or mouse movement turns it back on.".into())
        }
        Err(e) => fail(1, "SCREEN_OFF_FAILED", e),
    }
}

/// The temperature now, plus the running app's governor state (`state\governor.json`).
fn thermal_status(store: &Store) -> Out {
    let zone = sensors::cpu_temperature();
    let mut h = vec![match &zone {
        Some(z) => format!(
            "CPU temperature: {:.1} C ({}){}",
            z.celsius,
            z.name,
            if z.passive_limit_percent.is_some_and(|p| p < 100.0) || z.throttle_reasons.is_some_and(|r| r != 0.0) { ", FIRMWARE THROTTLING" } else { "" }
        ),
        None => "CPU temperature: unavailable".into(),
    }];
    let gov: Option<Value> = std::fs::read(store.path("state", "governor.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let age = gov.as_ref().and_then(|g| g.get("updated")?.as_u64()).map(|t| nocturnal_core::util::now_unix().saturating_sub(t));
    let live = RealSystem.app_running() && age.is_some_and(|a| a <= 60);
    match (&gov, live) {
        (Some(g), true) => {
            let d = &g["status"]["decision"];
            h.push(format!("Governor:        level {} (0-3), {}", d["level"], d["why"].as_str().unwrap_or("")));
            h.push(format!("{}{}", if cfg!(windows) { "CPU cap:         " } else { "CPU cap requested: " }, d["cap"].as_u64().map(|c| format!("{c} %")).unwrap_or_else(|| "none".into())));
            for k in ["paused", "error", "gpu_note"] {
                if let Some(m) = g["status"][k].as_str() {
                    h.push(format!("Note:            {m}"));
                }
            }
        }
        _ => h.push("Governor:        not running (the app is closed); no caps are applied by it now.".into()),
    }
    h.push(format!("Sensor:          {}", sensors::THERMAL_SOURCE));
    ok(json!({ "temperature": zone, "governor_running": live, "governor": if live { gov } else { None } }), h.join("
"))
}

/// Internal: the elevated network helper. Started by the app through UAC.
fn elevated_net(store: &Store, o: &Opts) -> Out {
    use nocturnal_core::log::{Level, log};
    let (Some(pid), Some(created), Some(sid)) = (o.parent, o.parent_created, o.user_sid.as_deref()) else {
        return fail(2, "INVALID_USAGE", "elevated-net needs --parent, --parent-created and --user-sid".into());
    };
    log(store, Level::Audit, "elevated_net_start", &format!("for app pid {pid}"));
    let r = nocturnal_core::elevated::run_helper(pid, created, sid);
    let detail = match &r {
        Ok(why) => format!("stopped: {why}"),
        Err(e) => format!("failed: {e}"),
    };
    log(store, Level::Audit, "elevated_net_stop", &detail);
    match r {
        Ok(why) => ok(json!({ "stopped": why }), format!("Elevated network mode stopped: {why}.")),
        Err(e) => fail(1, "ELEVATED_NET_FAILED", e),
    }
}

// ------------------------------------------------------------------ config, logs, diagnostics


fn config_list(store: &Store) -> Out {
    let s = nocturnal_core::config::load(store);
    let v = serde_json::to_value(&s).unwrap_or_default();
    let mut h = Vec::new();
    for k in nocturnal_core::config::keys() {
        h.push(format!("{k:<22} {}", v[k.as_str()]));
    }
    ok(json!({ "settings": v }), h.join("\n"))
}

fn config_get(store: &Store, key: &str) -> Out {
    match nocturnal_core::config::get_key(&nocturnal_core::config::load(store), key) {
        Ok(v) => ok(json!({ "key": key, "value": v }), format!("{key} = {v}")),
        Err(e) => fail(2, "UNKNOWN_SETTING", e),
    }
}

/// `config set` (value) or `config reset` (None = the default). Validated like the app; values
/// that need --unsafe are refused without it.
fn config_set(store: &Store, o: &Opts, key: &str, value: Option<&str>) -> Out {
    use nocturnal_core::config::{self, Settings};
    use nocturnal_core::log::{Level, log};
    let cur = config::load(store);
    let raw = match value {
        Some(v) => v.to_string(),
        None => match config::get_key(&Settings::default(), key) {
            Ok(serde_json::Value::String(s)) => s,
            Ok(v) => v.to_string(),
            Err(e) => return fail(2, "UNKNOWN_SETTING", e),
        },
    };
    let new = match config::with_key(&cur, key, &raw) {
        Ok(s) => s,
        Err(e) => return fail(2, "INVALID_VALUE", e),
    };
    let risky = new.unsafe_reasons(&cur);
    if !risky.is_empty() && !o.unsafe_ok {
        return fail(3, "NEEDS_UNSAFE", format!("Refused: {}. Add --unsafe if you really want this.", risky.join("; ")));
    }
    let before = config::get_key(&cur, key).unwrap_or_default();
    let after = config::get_key(&new, key).unwrap_or_default();
    let plan = format!("Would set {key} from {before} to {after}.");
    if o.dry_run {
        return ok(json!({ "dry_run": true, "key": key, "from": before, "to": after }), plan);
    }
    if let Some(stop) = confirm(o, &plan) {
        return stop;
    }
    match config::save_unsafe(store, &new) {
        Ok(()) => {
            log(store, Level::Audit, "ctl_config_set", &format!("{key}{}", if risky.is_empty() { "" } else { " (--unsafe)" }));
            ok(json!({ "key": key, "value": after }), format!("{key} = {after}. A running app picks it up within seconds."))
        }
        Err(e) => fail(1, "SETTINGS_WRITE_FAILED", e),
    }
}

/// `--since`, or what is wrong with it.
fn since_of(o: &Opts) -> Result<Option<std::time::Duration>, Out> {
    let bad = || fail(2, "INVALID_USAGE", "--since needs a number and s, m, h or d (e.g. 1h)".into());
    o.since.as_deref().map(|s| nocturnal_core::log::parse_since(s).ok_or_else(bad)).transpose()
}

fn logs_tail(store: &Store, o: &Opts) -> Out {
    use nocturnal_core::log;
    if let Some(l) = o.level.as_deref()
        && !matches!(l, "warn" | "error" | "danger")
    {
        return fail(2, "INVALID_USAGE", "--level must be warn, error or danger".into());
    }
    let since = match since_of(o) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let lines = log::tail(store, o.level.as_deref(), since, o.limit.unwrap_or(50));
    let h: Vec<String> = lines
        .iter()
        .map(|v| format!("{} {:<6} {:<28} {}", v["ts"].as_str().unwrap_or(""), v["level"].as_str().unwrap_or(""), v["event"].as_str().unwrap_or(""), v["detail"].as_str().unwrap_or("")))
        .collect();
    let text = if h.is_empty() { "No log lines match.".to_string() } else { h.join("\n") };
    ok(json!({ "lines": lines }), text)
}

fn logs_prune(store: &Store, o: &Opts) -> Out {
    let days = nocturnal_core::config::load(store).log_retention_days;
    let gone = nocturnal_core::log::prune(store, days, std::time::SystemTime::now(), o.dry_run);
    let what = if o.dry_run { "Would delete" } else { "Deleted" };
    let text = if gone.is_empty() { format!("No log files older than {days} days.") } else { format!("{what} {} log file(s) older than {days} days: {}", gone.len(), gone.join(", ")) };
    ok(json!({ "dry_run": o.dry_run, "retention_days": days, "files": gone }), text)
}

/// A folder in the app's data folder for an agent or the user to read; nothing is sent anywhere.
/// The wrap-up prompt text is removed; logs never contain prompts.
fn diagnostics_bundle(store: &Store) -> Out {
    let stamp = nocturnal_core::util::iso_utc(nocturnal_core::util::now_unix()).replace([':', '-'], "");
    let dir = match store.dir("diagnostics") {
        Ok(d) => d.join(&stamp),
        Err(e) => return fail(1, "BUNDLE_FAILED", e),
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(1, "BUNDLE_FAILED", e.to_string());
    }
    let mut files = Vec::new();
    let mut put = |name: &str, v: &Value| {
        if std::fs::write(dir.join(name), serde_json::to_vec_pretty(v).unwrap_or_default()).is_ok() {
            files.push(name.to_string());
        }
    };
    put("status.json", &status(store, false).data);
    put("doctor.json", &status(store, true).data);
    put("version.json", &version().data);
    let settings = serde_json::to_value(nocturnal_core::config::load(store)).unwrap_or_default();
    put("settings.json", &settings);
    for (name, src) in [("journal.json", store.journal_path()), ("journal.last.json", store.last_path()), ("governor.json", store.path("state", "governor.json")), ("run.json", store.path("state", "run.json"))] {
        if std::fs::copy(&src, dir.join(name)).is_ok() {
            files.push(name.to_string());
        }
    }
    if let Ok(rd) = std::fs::read_dir(store.path("logs", "")) {
        let _ = std::fs::create_dir_all(dir.join("logs"));
        for e in rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "log")) {
            if std::fs::copy(e.path(), dir.join("logs").join(e.file_name())).is_ok() {
                files.push(format!("logs{}{}", std::path::MAIN_SEPARATOR, e.file_name().to_string_lossy()));
            }
        }
    }
    ok(json!({ "folder": dir, "files": files }), format!("Diagnostics written to {} ({} files). Nothing was sent anywhere.", dir.display(), files.len()))
}

fn version() -> Out {
    let v = env!("CARGO_PKG_VERSION");
    ok(
        json!({ "app": v, "ctl": v, "journal_schema": JOURNAL_SCHEMA, "json_schema": JSON_SCHEMA }),
        format!("nocturnal-agents-ctl {v} (journal schema {JOURNAL_SCHEMA}, JSON schema {JSON_SCHEMA})"),
    )
}

fn cmd_watchdog(store: &Store, o: &Opts) -> Out {
    let (Some(pid), Some(created), Some(run_id)) = (o.parent, o.parent_created, o.run_id.as_deref()) else {
        return fail(2, "INVALID_USAGE", "watchdog needs --parent, --parent-created and --run-id".into());
    };
    if o.detach {
        return detach_watchdog(pid, created, run_id);
    }
    if let Err(e) = watchdog::wait_for_exit(pid, created) {
        return fail(1, "WATCHDOG_FAILED", e);
    }
    use nocturnal_core::log::{Level, log};
    use nocturnal_core::store::{RunState, read_run_marker};
    let clean = read_run_marker(store).is_some_and(|m| m.run_id == run_id && m.state == RunState::Clean);
    let exit = if clean { "clean exit" } else { "UNCLEAN exit" };
    let out = watchdog::after_parent_exit(&RealSystem, store, run_id, &known_exes());
    // Always on record, so a live test (or the user) can see the watchdog was there.
    let result = match &out {
        Ok(None) => "nothing to restore".to_string(),
        Ok(Some(r)) => format!("restored {} actions", r.actions.len()),
        Err(e) => format!("restore failed: {e}"),
    };
    log(store, Level::Audit, "watchdog_app_exited", &format!("run {run_id}: {exit}, {result}"));
    match out {
        Ok(None) => ok(json!({ "restored": false }), format!("App exited ({exit}); nothing to restore.")),
        Ok(Some(r)) => ok(json!({ "restored": true, "actions": r.actions }), report_text(&r, true)),
        Err(e) => fail(1, "WATCHDOG_FAILED", e),
    }
}

/// The intermediate process: start the real watchdog outside the app's process
/// tree, report its identity, exit. Its stdio is null, so the caller's pipe closes when we exit.
fn detach_watchdog(pid: u32, created: u64, run_id: &str) -> Out {
    #[cfg(windows)]
    use std::os::windows::process::CommandExt;
    #[cfg(target_os = "linux")]
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    #[cfg(windows)]
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    #[cfg(windows)]
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    #[cfg(windows)]
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    #[cfg(windows)]
    nocturnal_core::sys::stop_inheriting_std_handles(); // the watchdog must not hold the caller's pipe
    let Ok(me) = std::env::current_exe() else { return fail(1, "WATCHDOG_FAILED", "cannot find own executable".into()) };
    #[cfg(windows)]
    let spawn = |flags: u32| {
        Command::new(&me)
            .args(["watchdog", "--parent", &pid.to_string(), "--parent-created", &created.to_string(), "--run-id", run_id])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(flags)
            .spawn()
    };
    #[cfg(windows)]
    let base = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
    // Leave a kill-on-close job (e.g. a terminal) if allowed; otherwise stay in it.
    #[cfg(windows)]
    let spawned = spawn(base | CREATE_BREAKAWAY_FROM_JOB).or_else(|_| spawn(base));
    // In a scope of its own: ending the whole app (System Monitor, systemd) must not end its watchdog too.
    #[cfg(target_os = "linux")]
    let spawn = |own_scope: bool| {
        let mut c = if own_scope { Command::new("systemd-run") } else { Command::new(&me) };
        if own_scope {
            c.args(["--user", "--scope", "--quiet", "--collect", "--"]).arg(&me);
        }
        c.args(["watchdog", "--parent", &pid.to_string(), "--parent-created", &created.to_string(), "--run-id", run_id])
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0).spawn()
    };
    // systemd-run becomes the watchdog (same pid) once the scope exists; without systemd, start it directly.
    #[cfg(target_os = "linux")]
    let spawned = spawn(true).and_then(|mut c| {
        let (exe, words) = (format!("/proc/{}/exe", c.id()), format!("/proc/{}/cmdline", c.id()));
        for _ in 0..300 {
            // For a moment a new process still looks like this one, `--detach` and all: that is not the watchdog yet. The
            // words are read first, or the change to systemd-run could fall between the two looks.
            let new = std::fs::read(&words).is_ok_and(|w| !w.is_empty() && !w.split(|b| *b == 0).any(|w| w == b"--detach"));
            if new && std::fs::read_link(&exe).is_ok_and(|p| p == me) {
                return Ok(c);
            }
            if c.try_wait()?.is_some() {
                return Err(std::io::Error::other("systemd-run failed"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = c.kill();
        let _ = c.wait();
        Err(std::io::Error::other("systemd-run is too slow"))
    }).or_else(|_| spawn(false));
    let child = match spawned {
        Ok(c) => c,
        Err(e) => return fail(1, "WATCHDOG_FAILED", format!("cannot start the watchdog: {e}")),
    };
    match watchdog::process_created(child.id()) {
        Ok(c) => ok(json!({ "pid": child.id(), "created": c }), format!("watchdog started: pid {}", child.id())),
        Err(e) => fail(1, "WATCHDOG_FAILED", e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_reference_is_current() {
        let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
        for (file, windows) in [("CLI.md", false), ("CLI-windows.md", true)] {
            let (file, text) = (docs.join(file), help::markdown(windows));
            if std::env::var_os("UPDATE_DOCS").is_some() {
                assert!(std::fs::write(&file, &text).is_ok(), "write {}", file.display());
            }
            assert!(std::fs::read_to_string(&file).unwrap_or_default().replace("\r\n", "\n") == text, "{} is old: UPDATE_DOCS=1 cargo test -p nocturnal-agents-ctl", file.display());
            assert!(!text.contains("W|") && !text.contains("L|"));
        }
    }

    #[test]
    fn usage_errors_exit_2_and_help_exits_0() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(run(&s(&["--bogus"])), 2);
        assert_eq!(run(&s(&["frobnicate"])), 2);
        assert_eq!(run(&s(&[])), 2);
        assert_eq!(run(&s(&["help", "restore"])), 0);
        assert_eq!(run(&s(&["resources", "top", "--by", "nope"])), 2);
        assert_eq!(run(&s(&["power", "keep-awake", "auto"])), 3, "a change needs --yes; nothing is written");
        assert_eq!(run(&s(&["power", "keep-awake", "sideways"])), 2);
        for c in help::COMMANDS {
            assert!(help::command(c).is_some(), "missing help for {c}");
        }
    }
}
