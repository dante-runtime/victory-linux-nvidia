//! Translates every shader container of a folder for the host the game runs on here (waves of
//! 32, the view heap and records of that run) and prints one line for each: the label vkd3d and
//! the timing tools know the translation by (FNV-1 of the DXIL), and the file's name. With
//! `VICTORY_WAVE_WHY=1` the forms tried stand before each line on stderr, after `FILE <name>`.
//!
//!   rank_forms DIR VIEWS FIRST
fn fnv1(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| h.wrapping_mul(0x100_0000_01b3) ^ u64::from(b))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let number = |i: usize| args[i].parse::<u32>().expect("a number");
    let (views, first) = (number(2), number(3));
    victory_shader::emit::set_host_max_wave(32);
    victory_shader::emit::set_view_heap_limit(views - 1);
    victory_shader::emit::set_records(first);
    let mut files: Vec<_> = std::fs::read_dir(&args[1]).expect("DIR").flatten().map(|f| f.path()).collect();
    files.sort();
    for f in files {
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let bytes = std::fs::read(&f).expect("read");
        eprintln!("FILE {name}");
        match victory_shader::emit::translate(&bytes) {
            Ok(h) => println!("{:016x} {} {name}", fnv1(&h.dxil), h.dxil.len()),
            Err(e) => println!("- 0 {name} {e}"),
        }
    }
}
