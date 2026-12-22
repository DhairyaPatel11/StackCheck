use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    match stackcheck::puncover::cli::run(&args) {
        Ok(text) => {
            let _ = std::io::stdout().write_all(text.as_bytes());
            ExitCode::SUCCESS
        }
        Err(error) => {
            let text = stackcheck::render::clean_lines(&error.to_string());
            eprintln!("puncover-rs: {text}");
            ExitCode::from(2)
        }
    }
}
