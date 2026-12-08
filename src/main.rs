#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-service-dependency — unit dependency graph tool.

use service_dependency as lib;
use std::path::Path;
use std::process::ExitCode;

fn usage() -> ! {
    eprintln!("usage: sigmaos-service-dependency <cmd> [args]");
    eprintln!("  deps <unit-file>            show parsed deps of one unit");
    eprintln!("  scan <dir>                  build graph from unit dir");
    eprintln!("  required-by <dir> <unit>    reverse deps of a unit");
    eprintln!("  topo <dir>                  topological order (deps first)");
    eprintln!("  cycle <dir>                 detect dependency cycles");
    std::process::exit(2);
}

fn load(path: &Path) -> lib::UnitDeps {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unit")
        .to_string();
    lib::parse_unit_deps(&name, &text)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        usage();
    }
    match args[1].as_str() {
        "deps" if args.len() == 3 => {
            let ud = load(Path::new(&args[2]));
            for (kind, targets) in &ud.deps {
                for t in targets {
                    println!("{kind:?}: {t}");
                }
            }
            ExitCode::SUCCESS
        }
        "scan" if args.len() == 3 => match lib::scan_unit_dir(Path::new(&args[2])) {
            Ok(g) => {
                for (unit, targets) in &g.edges {
                    for t in targets {
                        let kinds = g.edge_kinds(unit, t);
                        let ks: Vec<String> = kinds.iter().map(|k| format!("{k:?}")).collect();
                        println!("{unit} -> {t} [{}]", ks.join(","));
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "required-by" if args.len() == 4 => match lib::scan_unit_dir(Path::new(&args[2])) {
            Ok(g) => {
                for u in g.required_by(&args[3]) {
                    println!("{u}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "topo" if args.len() == 3 => match lib::scan_unit_dir(Path::new(&args[2])) {
            Ok(g) => match g.topo_order() {
                Ok(order) => {
                    for u in order {
                        println!("{u}");
                    }
                    ExitCode::SUCCESS
                }
                Err(cyc) => {
                    eprintln!("dependency cycle: {}", cyc.join(" -> "));
                    ExitCode::FAILURE
                }
            },
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "cycle" if args.len() == 3 => match lib::scan_unit_dir(Path::new(&args[2])) {
            Ok(g) => match g.find_cycle() {
                Some(cyc) => {
                    println!("cycle: {}", cyc.join(" -> "));
                    ExitCode::FAILURE
                }
                None => {
                    println!("no cycles");
                    ExitCode::SUCCESS
                }
            },
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}
