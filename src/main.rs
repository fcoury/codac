use clap::Parser;

fn main() {
    let cli = codac::cli::Cli::parse();
    if let Err(err) = codac::app::run(cli) {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}
