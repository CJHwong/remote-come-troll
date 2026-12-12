fn main() {
    if let Err(error) = rc_troll_tmux::run(std::env::args().skip(1).collect()) {
        eprintln!("rc-troll-tmux: {error}");
        std::process::exit(1);
    }
}
