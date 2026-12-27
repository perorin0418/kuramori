use kuramori::entry::command;
use kuramori::foundation::infrastructure::system;
use std::os::unix::fs::MetadataExt;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // 自分のプロセスの所有者。読めなければ、root ではないとみなす。
    let uid = std::fs::metadata("/proc/self").map_or(u32::MAX, |m| m.uid());
    std::process::exit(command::run(&system::environment(), &args, uid));
}
