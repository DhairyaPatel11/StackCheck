//! Rebuilds `examples/build` with a real ARM GCC and a real Puncover.
//!
//!     cargo run --example generate [OUTPUT_DIR]
//!
//! STACKCHECK_GCC_PREFIX  tool prefix, e.g. C:/arm/bin/arm-none-eabi-
//! STACKCHECK_PUNCOVER    path of the puncover program

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Scenario {
    name: &'static str,
    optimize: &'static str,
    /// Output name and the order in which the objects are linked.
    builds: &'static [(&'static str, &'static [&'static str])],
    targets: &'static [&'static str],
}

const SCENARIOS: [Scenario; 3] = [
    Scenario {
        name: "name-collision",
        optimize: "-O0",
        builds: &[
            ("normal", &["main", "sensor", "telemetry"]),
            ("reversed", &["main", "telemetry", "sensor"]),
        ],
        targets: &["process:::128", "sensor_task:::1024"],
    },
    Scenario {
        name: "same-file-name",
        optimize: "-O0",
        builds: &[("firmware", &["main", "a/util", "b/util"])],
        targets: &["a_task:::128", "b_task:::128"],
    },
    Scenario {
        name: "dropped-callee",
        optimize: "-O2",
        builds: &[("firmware", &["main", "a", "b"])],
        targets: &["a_task:::128", "work:::128"],
    },
];

fn run(command: &mut Command) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|e| format!("cannot run {command:?}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{command:?} failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// Builds every scenario, each on its own thread.
pub fn generate(output: &Path) -> Result<(), String> {
    std::thread::scope(|scope| {
        let jobs: Vec<_> = SCENARIOS
            .iter()
            .map(|scenario| scope.spawn(move || build(scenario, output)))
            .collect();
        jobs.into_iter()
            .try_for_each(|job| job.join().unwrap_or_else(|_| Err("build panicked".into())))
    })
}

fn build(scenario: &Scenario, output: &Path) -> Result<(), String> {
    let prefix = env::var("STACKCHECK_GCC_PREFIX").ok();
    let gcc = format!("{}gcc", prefix.as_deref().unwrap_or("arm-none-eabi-"));
    let puncover = env::var("STACKCHECK_PUNCOVER").unwrap_or_else(|_| "puncover".into());
    let io = |e: std::io::Error| e.to_string();
    let cpu = ["-mcpu=cortex-m4", "-mthumb"];
    // Keeps this machine's paths out of the files. Puncover's Windows build
    // only understands paths that start with a drive letter.
    let root = if cfg!(windows) {
        "C:/stackcheck"
    } else {
        "/stackcheck"
    };

    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(scenario.name);
    let build = output.join(scenario.name);
    fs::create_dir_all(&build).map_err(io)?;
    let build = std::path::absolute(&build).map_err(io)?;

    for unit in scenario.builds[0].1 {
        let object = build.join(format!("{unit}.o"));
        fs::create_dir_all(object.parent().unwrap_or(&build)).map_err(io)?;
        run(Command::new(&gcc)
            .current_dir(&source)
            .args(cpu)
            .args([scenario.optimize, "-g", "-ffreestanding", "-fno-lto"])
            .arg("-fstack-usage")
            .arg(format!("-fdebug-prefix-map={}={root}", source.display()))
            .args(["-c", &format!("{unit}.c"), "-o"])
            .arg(object))?;
    }
    for (name, order) in scenario.builds {
        let elf = format!("{name}.elf");
        run(Command::new(&gcc)
            .current_dir(&build)
            .args(cpu)
            .args(["-nostdlib", "-Wl,-e,Reset_Handler"])
            .args(["-Wl,-Ttext=0x08000000", "-Wl,-z,max-page-size=4096"])
            .args(order.iter().map(|unit| format!("{unit}.o")))
            .args(["-o", &elf]))?;

        // Puncover appends to an existing report, so start clean.
        let report = build.join(format!("{name}.json"));
        if report.exists() {
            fs::remove_file(&report).map_err(io)?;
        }
        let mut command = Command::new(&puncover);
        command.current_dir(&build);
        if let Some(prefix) = &prefix {
            command.args(["--gcc-tools-base", prefix]);
        }
        command
            .args([elf.as_str(), "--build-dir", ".", "--generate-report"])
            .args(["--non-interactive", "--report-tag", name])
            .args(["--report-filename", name]);
        for target in scenario.targets {
            command.args(["--report-max-static-stack-usage", target]);
        }
        run(&mut command)?;
    }
    Ok(())
}

#[allow(dead_code)] // unused when the integration test includes this file
fn main() {
    let output = env::args().nth(1).map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/build"),
        PathBuf::from,
    );
    match generate(&output) {
        Ok(()) => println!("Built examples in {}", output.display()),
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }
}
