#[derive(Debug)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub vector: bool,
}
