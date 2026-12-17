fn main() {
    let code = exlibris::main_with(std::env::args_os().collect(), &exlibris::Web, &mut std::io::stdout().lock(), &mut std::io::stderr());
    std::process::exit(code);
}
