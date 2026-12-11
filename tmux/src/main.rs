fn main() {
    if let Err(error) = agent_stat_tmux::run(std::env::args().skip(1).collect()) {
        eprintln!("agent-stat-tmux: {error}");
        std::process::exit(1);
    }
}
