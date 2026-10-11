use linuxxy_core::VERSION;

fn version_line(version: &str) -> String {
    format!("linuxxy {version}")
}

fn main() {
    println!("{}", version_line(VERSION));
}
