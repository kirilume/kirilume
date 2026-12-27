fn main() {
    let args: Vec<String> = std::env::args().collect();
    let ar = krkr_core::filesystem::archive::Xp3Archive::open_file(std::path::Path::new(&args[1])).unwrap();
    let bytes = ar.read(&args[2]).unwrap();
    std::fs::write(&args[3], bytes).unwrap();
}
