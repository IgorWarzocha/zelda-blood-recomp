fn main() {
    if let Err(error) = shader::benchmark::run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        eprintln!("captured-preparation: {error}");
        std::process::exit(1);
    }
}
