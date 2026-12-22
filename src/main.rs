fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let env_log = std::env::var("SUBLIME_LOG").ok();
    // The commands that read no file run where they are. Everything else
    // may convert, and a conversion has the same stack on every platform:
    // the readers' nesting limit is sized for it.
    let reads_no_file = matches!(
        args.first().map(String::as_str),
        Some("check" | "formats" | "paths" | "version" | "help")
    );
    let run = move || sublime::cli::run(args, env_log);
    let exit_code = if reads_no_file {
        run()
    } else {
        let worker = std::thread::Builder::new()
            .stack_size(sublime::limits::STACK)
            .spawn(run)
            .expect("the conversion thread starts");
        worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    };
    std::process::exit(exit_code.as_i32());
}
