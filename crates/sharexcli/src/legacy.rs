//! Command-line destination instance, routing, migration, and upload commands
//! (`ShareX/ShareX#8868`, `R008 §3.10`, ported from `XerahS.CLI/Commands/RouteCommand.cs`).
//!
//! Usage:
//!
//! ```text
//!   sharex instance list
//!   sharex instance add <uploader> <name>
//!   sharex instance duplicate <source> [new-name]
//!   sharex instance rename <source> <new-name>
//!   sharex instance remove <instance> [--replace-with <other>]
//!   sharex route list
//!   sharex route set <extension|file-type> <uploader|instance>
//!   sharex route remove <extension|file-type>
//!   sharex route explain [--as-file] <file>
//!   sharex route migrate [--apply | --repair-hotkeys]
//!   sharex upload [--as-file] [--explain] [--instance <name-or-id> | --uploader <target>] <file>
//! ```
//!
//! `sharexcli` (the [`crate::agent`] module) is the strict, JSON-speaking form of the same commands.

use crate::ops::{self, Context};
use sharex_uploaders::oauth::secrets::PlatformSecretStore;
use sharex_uploaders::routes::{RouteOutcome, RouteStore, RouteTarget};
use sharex_uploaders::UploadersConfig;
use std::path::Path;
use std::sync::Arc;

/// A switch the app accepts in front of everything else, written with `-`, `--` or `/`.
pub fn is_leading_start_option(arg: &str) -> bool {
    let Some(name) = arg
        .strip_prefix("--")
        .or_else(|| arg.strip_prefix('-'))
        .or_else(|| arg.strip_prefix('/'))
    else {
        return false;
    };
    name.eq_ignore_ascii_case("portable")
        || name.eq_ignore_ascii_case("p")
        || name.eq_ignore_ascii_case("sandbox")
        || name.eq_ignore_ascii_case("silent")
        || name.eq_ignore_ascii_case("s")
        || name.eq_ignore_ascii_case("multi")
        || name.eq_ignore_ascii_case("m")
}

/// Where the verb is: the first argument that isn't a switch, `/portable`, `/p`, `/sandbox` and `/silent` being the
/// switches written with a slash that the start accepts.
pub fn verb_index(args: &[String]) -> Option<usize> {
    args.iter().position(|a| !a.starts_with('-') && !is_leading_start_option(a))
}

/// Whether a verb is the parameter of a switch instead: `sharex -task upload a.png` starts the task named `upload`.
pub fn is_switch_value(args: &[String], verb: usize) -> bool {
    verb > 0 && {
        let before = args[verb - 1].trim_start_matches(['-', '/']);
        before.eq_ignore_ascii_case("task") || before.eq_ignore_ascii_case("workflow")
    }
}

/// Checks if the command line invokes `instance`, `route`, or `upload`; if so, runs it and returns `Some(exit_code)`.
pub fn try_run(args: &[String]) -> Option<i32> {
    let sub_idx = verb_index(args)?;
    let cmd = args[sub_idx].as_str();
    if cmd != "route" && cmd != "upload" && cmd != "instance" {
        return None;
    }
    if is_switch_value(args, sub_idx) {
        return None;
    }

    let context = Context::load(args);
    let rest = &args[sub_idx + 1..];
    let code = match cmd {
        "instance" => run_instance(rest, &context.uploaders, &context.routes, &context.secrets),
        "route" => run_route(rest, &context),
        "upload" => run_upload(rest, &context),
        _ => unreachable!(),
    };
    Some(code)
}

fn run_instance(args: &[String], uploaders: &UploadersConfig, store: &RouteStore, secrets: &PlatformSecretStore) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        print_instance_usage();
        return 1;
    };
    match sub {
        "list" => {
            let table = store.snapshot();
            if table.instances.is_empty() {
                println!("No destination instances configured. Seed them from legacy settings with: sharex route migrate --apply");
                return 0;
            }
            for inst in &table.instances {
                let accepts: Vec<&str> = inst.accepts.iter().map(|a| a.display_name()).collect();
                println!("{}  [{}]  id={}  accepts={}", inst.name, inst.uploader, inst.id, accepts.join(", "));
            }
            0
        }
        "add" => {
            if args.len() < 3 {
                eprintln!("Usage: sharex instance add <uploader> <name>");
                return 1;
            }
            let uploader_id = match ops::resolve_uploader_id(&args[1]) {
                Ok(id) => id,
                Err(e) => {
                    eprintln!("{e}");
                    return 1;
                }
            };
            let name = args[2..].join(" ");
            match store.update(|t| t.add_instance_from_config(&name, &uploader_id, uploaders, None, Some(secrets))) {
                Ok(inst) => {
                    println!("Added instance '{}' [{}] ({})", inst.name, inst.uploader, inst.id);
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "duplicate" => {
            if args.len() < 2 {
                eprintln!("Usage: sharex instance duplicate <source> [new-name]");
                return 1;
            }
            let src = &args[1];
            let new_name = (args.len() >= 3).then(|| args[2..].join(" "));
            match store.update(|t| t.duplicate_instance(src, new_name.as_deref(), Some(secrets))) {
                Ok(inst) => {
                    println!("Duplicated as '{}' [{}] ({})", inst.name, inst.uploader, inst.id);
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "rename" => {
            if args.len() < 3 {
                eprintln!("Usage: sharex instance rename <source> <new-name>");
                return 1;
            }
            let src = &args[1];
            let new_name = args[2..].join(" ");
            match store.update(|t| t.rename_instance(src, &new_name)) {
                Ok(()) => {
                    println!("Renamed '{src}' -> '{new_name}'.");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "remove" | "rm" => {
            if args.len() < 2 {
                eprintln!("Usage: sharex instance remove <instance> [--replace-with <other>]");
                return 1;
            }
            let target = &args[1];
            let mut replacement: Option<String> = None;
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--replace-with" && i + 1 < args.len() {
                    replacement = Some(args[i + 1].clone());
                    i += 2;
                } else {
                    i += 1;
                }
            }
            match store.update(|t| t.remove_instance(target, replacement.as_deref(), Some(secrets))) {
                Ok(()) => {
                    println!("Removed instance '{target}'.");
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        _ => {
            print_instance_usage();
            1
        }
    }
}

fn run_route(args: &[String], context: &Context) -> i32 {
    let Context { uploaders, routes: store, .. } = context;
    let Some(sub) = args.first().map(String::as_str) else {
        print_route_usage();
        return 1;
    };
    match sub {
        "list" => {
            let table = store.snapshot();
            if table.file_type_overrides.is_empty() && table.routes.is_empty() {
                println!("No file type routes. Add one with: sharex route set <extension|file-type> <uploader|instance>");
                return 0;
            }
            if !table.file_type_overrides.is_empty() {
                println!("Extension overrides:");
                for r in &table.file_type_overrides {
                    let target_desc = match RouteTarget::resolve_with_table(&r.target, uploaders, &table) {
                        Ok(t) => format!("{} ({})", t.describe(), t.canonical_target()),
                        Err(_) => format!("(missing target '{}')", r.target),
                    };
                    println!("  .{:<10} -> {target_desc}", r.extension);
                }
            }
            if !table.routes.is_empty() {
                println!("File type routes:");
                for r in &table.routes {
                    let ft_name = table.file_type_name(&r.file_type);
                    let inst_desc = match table.instance_by_id(&r.instance_id) {
                        Some(inst) => format!("{} [{}] ({})", inst.name, inst.uploader, inst.id),
                        None => format!("(missing instance {})", r.instance_id),
                    };
                    println!("  {:<12} -> {inst_desc}", ft_name);
                }
            }
            0
        }
        "set" => {
            if args.len() < 3 {
                eprintln!("Usage: sharex route set <extension|file-type> <uploader|instance>");
                return 1;
            }
            match ops::set_route(context, &args[1], &args[2..].join(" ")) {
                Ok(set) => {
                    println!("{}", set.summary());
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "remove" | "rm" => {
            if args.len() < 2 {
                eprintln!("Usage: sharex route remove <extension|file-type>");
                return 1;
            }
            match ops::remove_route(context, &args[1]) {
                Ok((true, key)) => {
                    println!("Removed the route for {}.", key.quoted());
                    0
                }
                Ok((false, key)) => {
                    println!("No route for {}.", key.quoted());
                    1
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        "explain" => {
            let mut as_file = false;
            let mut file = None;
            for arg in &args[1..] {
                if arg == "--as-file" {
                    as_file = true;
                } else if !arg.starts_with('-') && file.is_none() {
                    file = Some(arg.as_str());
                }
            }
            let Some(file) = file else {
                eprintln!("Usage: sharex route explain [--as-file] <file>");
                return 1;
            };
            explain_file(file, as_file, None, context)
        }
        "migrate" => {
            let apply = args.iter().any(|a| a == "--apply");
            let repair = args.iter().any(|a| a == "--repair-hotkeys");
            match ops::migrate(context, apply, repair) {
                Ok(ops::Migration::Repaired { unmatched, changed, hotkeys_path }) => {
                    for line in &unmatched {
                        println!("{line}");
                    }
                    println!("Repaired the route overrides of {changed} hotkey(s) in {}.", hotkeys_path.display());
                    0
                }
                Ok(ops::Migration::Preview { summary }) => {
                    print!("{summary}");
                    println!("Dry run only. Pass --apply to write FileTypeRoutes.json and the hotkeys' route overrides (UploadersConfig.json is never modified).");
                    0
                }
                Ok(ops::Migration::Applied { summary, changed, hotkeys_path }) => {
                    print!("{summary}");
                    println!(
                        "Wrote migrated instances and routes to {} and the route overrides of {changed} hotkey(s) to {} (UploadersConfig.json unchanged).",
                        context.routes.path().display(),
                        hotkeys_path.display()
                    );
                    0
                }
                Err(e) => {
                    print!("{}", e.summary);
                    eprintln!("{}", e.message);
                    1
                }
            }
        }
        _ => {
            print_route_usage();
            1
        }
    }
}

fn run_upload(args: &[String], context: &Context) -> i32 {
    let mut as_file = false;
    let mut explain = false;
    let mut uploader_arg: Option<String> = None;
    let mut file: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--as-file" => as_file = true,
            "--explain" => explain = true,
            "--uploader" | "--instance" => {
                if i + 1 < args.len() {
                    i += 1;
                    uploader_arg = Some(args[i].clone());
                } else {
                    eprintln!("{} requires an uploader or instance name/ID.", args[i]);
                    return 1;
                }
            }
            a if !a.starts_with('-') && file.is_none() => file = Some(a.to_string()),
            _ => {}
        }
        i += 1;
    }

    let Some(file_str) = file else {
        eprintln!("Usage: {UPLOAD_USAGE}");
        return 1;
    };

    let table = context.routes.snapshot();
    let explicit = match uploader_arg {
        Some(ref q) => match RouteTarget::resolve_with_table(q, &context.uploaders, &table) {
            Ok(t) => Some(t),
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        },
        None => None,
    };

    if explain {
        return explain_file(&file_str, as_file, explicit.as_ref(), context);
    }

    if let Some(message) = ops::upload_disabled_message(context) {
        eprintln!("{message}");
        return 1;
    }

    let path = Path::new(&file_str);
    let data = match std::fs::read(path) {
        Ok(d) => Arc::<[u8]>::from(d),
        Err(e) => {
            eprintln!("Cannot read '{}': {e}", path.display());
            return 1;
        }
    };
    let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| file_str.clone());
    let kind = ops::data_kind_for(path, &context.app_config, as_file);
    let result = ops::upload(context, &table, &file_name, data, kind, explicit.as_ref());
    if !result.errors.is_empty() {
        if !result.error_title.is_empty() {
            eprintln!("{}\n", result.error_title);
        }
        eprintln!("{}", result.errors_text());
        return 1;
    }
    let out = result.best_url();
    if !out.is_empty() {
        println!("{out}");
    }
    0
}

fn explain_file(file: &str, as_file: bool, explicit: Option<&RouteTarget>, context: &Context) -> i32 {
    let path = Path::new(file);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| file.to_string());
    let kind = ops::data_kind_for(path, &context.app_config, as_file);

    match ops::resolve_route(context, &context.routes.snapshot(), &name, kind, explicit) {
        RouteOutcome::Resolved(res) => {
            println!("{name} -> {} ({})", res.target.describe(), res.target.canonical_target());
            println!("Rule: {}", res.rule_description);
            0
        }
        RouteOutcome::BrokenRoute { extension, missing_target } => {
            println!("{name} -> broken route (missing target '{missing_target}')");
            println!("Rule: route for '{extension}' points to a missing or removed uploader (upload will stop rather than redirect).");
            1
        }
    }
}

const INSTANCE_USAGE_LINES: &[&str] = &[
    "  sharex instance list",
    "  sharex instance add <uploader> <name>",
    "  sharex instance duplicate <source> [new-name]",
    "  sharex instance rename <source> <new-name>",
    "  sharex instance remove <instance> [--replace-with <other>]",
];

const ROUTE_USAGE_LINES: &[&str] = &[
    "  sharex route list",
    "  sharex route set <extension|file-type> <uploader|instance>",
    "  sharex route remove <extension|file-type>",
    "  sharex route explain [--as-file] <file>",
    "  sharex route migrate [--apply | --repair-hotkeys]",
];

const UPLOAD_USAGE: &str = "sharex upload [--as-file] [--explain] [--instance <name-or-id> | --uploader <target>] <file>";

pub fn usage_text() -> String {
    let mut out = String::new();
    for line in INSTANCE_USAGE_LINES.iter().chain(ROUTE_USAGE_LINES.iter()) {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str("  ");
    out.push_str(UPLOAD_USAGE);
    out
}

fn print_instance_usage() {
    eprintln!("Usage:");
    for line in INSTANCE_USAGE_LINES {
        eprintln!("{line}");
    }
}

fn print_route_usage() {
    eprintln!("Usage:");
    for line in ROUTE_USAGE_LINES {
        eprintln!("{line}");
    }
}
