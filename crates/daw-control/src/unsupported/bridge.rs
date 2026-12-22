//! Stand-in for systems without Unix sockets.

pub const FLAG: &str = "--mcp";

pub fn client_config() -> String {
    String::new()
}

pub fn run() -> i32 {
    eprintln!("agent control is not available on this system");
    1
}
