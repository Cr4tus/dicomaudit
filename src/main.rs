fn main() {
    std::process::exit(dicomaudit::cli::main_with_args(std::env::args_os()));
}
