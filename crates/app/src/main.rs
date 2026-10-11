use linuxxy_core::VERSION;

fn version_line(version: &str) -> String {
    format!("linuxxy {version}")
}

fn main() {
    println!("{}", version_line(VERSION));
}

#[cfg(test)]
mod tests {
    use super::version_line;

    #[test]
    fn version_line_is_prefixed() {
        assert_eq!(version_line("0.1.0"), "linuxxy 0.1.0");
    }
}
