use std::io::Write;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = match std::env::args_os()
        .skip(1)
        .map(|a| a.into_string())
        .collect::<Result<_, _>>()
    {
        Ok(args) => args,
        Err(bad) => {
            eprintln!("stackcheck: argument is not valid Unicode: {bad:?}");
            return ExitCode::from(2);
        }
    };
    match stackcheck::cli::run(&args) {
        Ok(outcome) => {
            // A closed pipe (`stackcheck ... | head`) must not change the verdict.
            let _ = std::io::stdout().write_all(outcome.stdout.as_bytes());
            ExitCode::from(outcome.code)
        }
        Err(error) => {
            let text = stackcheck::render::clean_lines(&error.to_string());
            eprintln!("stackcheck: {text}");
            ExitCode::from(2)
        }
    }
}
