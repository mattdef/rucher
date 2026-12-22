use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Petit binaire d'aide pour les tests de supervision cross-platform.
///
/// Modes :
/// - `sleep <ms>` : dort puis sort.
/// - `spawn-child <ms>` : imprime `ready`, attend une ligne sur stdin, lance un
///   petit-enfant `sleep <ms>` qui hérite de stdout, imprime `grandchild <pid>`,
///   puis dort.
/// - `stderr <count>` : écrit `count` lignes sur stderr (dont une très longue) puis sort.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("sleep") => {
            let ms = parse_ms(&args, 2);
            std::thread::sleep(Duration::from_millis(ms));
        }
        Some("spawn-child") => {
            let ms = parse_ms(&args, 2);
            println!("ready");
            let _ = std::io::stdout().flush();
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            let exe = std::env::current_exe().expect("current exe");
            let mut child = Command::new(exe)
                .arg("sleep")
                .arg(ms.to_string())
                .stdin(Stdio::null())
                .stdout(Stdio::inherit())
                .stderr(Stdio::inherit())
                .spawn()
                .expect("spawn grandchild");
            println!("grandchild {}", child.id());
            let _ = std::io::stdout().flush();
            let _ = child.wait();
        }
        Some("stderr") => {
            let count = args
                .get(2)
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(3);
            for index in 0..count {
                if index == 0 {
                    let long = "x".repeat(2000);
                    eprintln!("ligne-longue-{long}");
                } else {
                    eprintln!("ligne-{index}");
                }
            }
        }
        _ => {
            eprintln!("usage: rucher-supervise-helper <sleep|spawn-child|stderr> [arg]");
            std::process::exit(2);
        }
    }
}

fn parse_ms(args: &[String], index: usize) -> u64 {
    args.get(index)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(30_000)
}
