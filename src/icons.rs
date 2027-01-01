//! Vlastné ikony na mriežke 24×24 v malom zápise:
//! `M x y` začiatok, `L x y` čiara, `C` bezier, `Z` uzavrieť,
//! `O cx cy r` kruh, `R x y w h r` zaoblený obdĺžnik, `A cx cy r od do` oblúk v stupňoch.

pub const PEN: &str = "M 4 20 L 5.2 15.4 L 16.4 4.2 L 19.8 7.6 L 8.6 18.8 Z M 14 6.6 L 17.4 10";
pub const LINE: &str = "M 5 19 L 19 5";
pub const ARROW: &str = "M 5 19 L 19 5 M 10 5 L 19 5 L 19 14";
pub const FRAME: &str = "R 3.6 5.6 16.8 12.8 1.4";
pub const MARKER: &str = "M 7 14 L 15.4 4.4 L 19.8 8.2 L 11.4 17.8 L 7.4 18 Z M 4 21 L 14 21";
pub const LETTER: &str = "M 5 8 L 5 5 L 19 5 L 19 8 M 12 5 L 12 19 M 9 19 L 15 19";
pub const BLUR: &str = "M 12 3.4 C 8 8.6 5.6 11.4 5.6 14.4 C 5.6 22.6 18.4 22.6 18.4 14.4 C 18.4 11.4 16 8.6 12 3.4 Z";
pub const COVER: &str = "R 3.6 5.6 16.8 12.8 1.4 M 4.4 13.6 L 11.8 6 M 6 18 L 17.6 6 M 12.2 18 L 19.8 10.2";
pub const NUMBER: &str = "O 12 12 8.6 M 9.8 9.6 L 12.4 7.8 L 12.4 16.4";
pub const PRINT: &str = "M 7 9 L 7 3.6 L 17 3.6 L 17 9 M 7 17 L 4 17 L 4 9 L 20 9 L 20 17 L 17 17 M 7 14 L 17 14 L 17 20.6 L 7 20.6 Z";
pub const SCAN: &str = "M 3.6 8 L 3.6 3.6 L 8 3.6 M 16 3.6 L 20.4 3.6 L 20.4 8 M 20.4 16 L 20.4 20.4 L 16 20.4 M 8 20.4 L 3.6 20.4 L 3.6 16 M 8 9 L 16 9 M 12 9 L 12 16";
pub const UNDO: &str = "M 8.4 5 L 4 9.4 L 8.4 13.8 M 4 9.4 L 14 9.4 C 21.6 9.4 21.6 19 14 19 L 9 19";
pub const CAMERA: &str = "M 3 8.4 C 3 7.4 3.7 6.8 4.7 6.8 L 7.6 6.8 L 9.4 4 L 14.6 4 L 16.4 6.8 L 19.3 6.8 C 20.3 6.8 21 7.4 21 8.4 L 21 18 C 21 19 20.3 19.7 19.3 19.7 L 4.7 19.7 C 3.7 19.7 3 19 3 18 Z O 12 13 3.8";
pub const MOUSE: &str = "R 6 3 12 18 6 M 12 7 L 12 10.4";
pub const PHONE: &str = "R 6.4 2.6 11.2 18.8 2.6 M 10.6 18.2 L 13.4 18.2";
pub const GAMEPAD: &str = "R 2.6 6.4 18.8 11.2 5.6 M 6 12 L 10 12 M 8 10 L 8 14 O 16.6 10.6 0.6 O 14.6 13.4 0.6";
pub const KEYBOARD: &str = "R 2.6 5.6 18.8 12.8 2.4 M 6.4 9.6 L 6.5 9.6 M 10 9.6 L 10.1 9.6 M 13.8 9.6 L 13.9 9.6 M 17.5 9.6 L 17.6 9.6 M 7.6 14.4 L 16.4 14.4";
pub const MUSIC: &str = "O 6.8 17.6 2.8 O 17 15.6 2.8 M 9.6 17.6 L 9.6 6.2 L 19.8 4 L 19.8 15.6";
pub const GLOBE: &str = "O 12 12 9 M 3 12 L 21 12 M 12 3 C 7.4 7.5 7.4 16.5 12 21 M 12 3 C 16.6 7.5 16.6 16.5 12 21";
pub const BELL: &str = "M 4.5 17 C 6.4 15 6 13 6 10.5 C 6 2.2 18 2.2 18 10.5 C 18 13 17.6 15 19.5 17 Z M 10 20.4 C 10.8 21.4 13.2 21.4 14 20.4";
pub const FOLDER: &str = "M 3 17.8 L 3 6.2 C 3 5.2 3.7 4.5 4.7 4.5 L 9 4.5 L 11.3 7.2 L 19.3 7.2 C 20.3 7.2 21 7.9 21 8.9 L 21 17.8 C 21 18.8 20.3 19.5 19.3 19.5 L 4.7 19.5 C 3.7 19.5 3 18.8 3 17.8 Z";
pub const CLIPBOARD: &str = "R 5 4.6 14 16.4 2.6 R 9 2.6 6 4 1.4";
pub const GRID: &str = "R 3.5 3.5 7 7 1.6 R 13.5 3.5 7 7 1.6 R 3.5 13.5 7 7 1.6 R 13.5 13.5 7 7 1.6";
pub const SLIDERS: &str = "M 3 6 L 12 6 M 16.5 6 L 21 6 M 14.2 3.6 L 14.2 8.4 M 3 12 L 6 12 M 10.5 12 L 21 12 M 8.2 9.6 L 8.2 14.4 M 3 18 L 13 18 M 17.5 18 L 21 18 M 15.2 15.6 L 15.2 20.4";
pub const DOTS: &str = "O 5 9 0.6 O 12 9 0.6 O 19 9 0.6 O 5 15.5 0.6 O 12 15.5 0.6 O 19 15.5 0.6";
pub const HEADSET: &str = "M 4 14 L 4 12 C 4 1.6 20 1.6 20 12 L 20 14 R 3.2 13.4 4.6 7 1.9 R 16.2 13.4 4.6 7 1.9";
pub const GEAR: &str = "O 12 12 2.8 O 12 12 6.6 M 12 5.4 L 12 3 M 12 18.6 L 12 21 M 5.4 12 L 3 12 M 18.6 12 L 21 12 M 7.33 7.33 L 5.64 5.64 M 16.67 16.67 L 18.36 18.36 M 7.33 16.67 L 5.64 18.36 M 16.67 7.33 L 18.36 5.64";
pub const PALETTE: &str = "M 12 3 C 6.6 3 3 7 3 12 C 3 17 7 21 11.8 21 C 14.2 21 14.4 19.4 13.7 18.2 C 12.9 16.7 13.9 15 15.7 15 L 17.4 15 C 19.8 15 21 13.6 21 11.4 C 21 6.6 17 3 12 3 Z O 7.6 11.6 0.7 O 10.4 7.4 0.7 O 15.4 7.8 0.7";
pub const SPEAKER: &str =
    "M 4 9.6 L 7.4 9.6 L 12 5.6 L 12 18.4 L 7.4 14.4 L 4 14.4 Z A 12 12 4 -40 40 A 12 12 8 -42 42";
pub const SPEAKER_OFF: &str = "M 4 9.6 L 7.4 9.6 L 12 5.6 L 12 18.4 L 7.4 14.4 L 4 14.4 Z M 15.6 9.4 L 20.8 14.6 M 20.8 9.4 L 15.6 14.6";
pub const INFO: &str = "O 12 12 9 M 12 11 L 12 16.4 M 12 7.6 L 12 7.7";
pub const PIN: &str =
    "M 9 3 L 15 3 L 14.4 10 L 17.6 13.6 L 6.4 13.6 L 9.6 10 Z M 11.8 13.6 L 12.2 13.6 L 12.2 21 L 11.8 21 Z";
pub const TRASH: &str = "M 4.5 6.5 L 19.5 6.5 M 9 6.5 L 9.6 3.8 L 14.4 3.8 L 15 6.5 M 6.4 6.5 L 7.3 20 L 16.7 20 L 17.6 6.5 M 10 10.5 L 10.3 16.5 M 14 10.5 L 13.7 16.5";
pub const BIN: &str = "M 5.5 6.5 L 18.5 6.5 L 17 21.5 C 16.9 22.3 16.3 23 15.5 23 L 8.5 23 C 7.7 23 7.1 22.3 7 21.5 Z";
pub const BIN_LID: &str =
    "M 5 6.5 C 5 5.4 8.1 4.5 12 4.5 C 15.9 4.5 19 5.4 19 6.5 C 19 7.6 15.9 8.5 12 8.5 C 8.1 8.5 5 7.6 5 6.5 Z";
pub const BIN_RIBS: &str = "M 9 10 L 9.75 20 M 12 10 L 12 20 M 15 10 L 14.25 20";
pub const PAPER: &str = "M 6.6 6.8 L 6 4.2 L 8.4 3.4 L 9 1.2 L 12.2 2.2 L 14.4 0.8 L 15.6 3 L 18 3.8 L 17.2 6.6 L 14.6 7.6 L 12 6.6 L 9.2 7.8 Z";
pub const PAPER_FOLDS: &str = "M 9 3.6 L 11 5.2 L 12.2 2.8 M 11 5.2 L 10 7 M 14.2 2.6 L 13.6 4.8 L 16 5.6 M 13.6 4.8 L 12 6.4";
pub const CLOSE: &str = "M 6 6 L 18 18 M 18 6 L 6 18";
pub const CHECK: &str = "M 5 12.6 L 10 17.4 L 19 7.4";
pub const LEFT: &str = "M 14.5 5 L 7.5 12 L 14.5 19";
pub const RIGHT: &str = "M 9.5 5 L 16.5 12 L 9.5 19";
pub const UP: &str = "M 5 15.5 L 12 8.5 L 19 15.5";
pub const DOWN: &str = "M 5 8.5 L 12 15.5 L 19 8.5";
pub const TEXT: &str = "M 4 6 L 20 6 M 4 12 L 20 12 M 4 18 L 13 18";
pub const LINK: &str = "M 10 14 C 12 16 14.5 15.8 16.2 14.2 L 19 11.4 C 23 6.8 17 1.4 12.8 5 L 11.4 6.4 M 14 10 C 12 8 9.5 8.2 7.8 9.8 L 5 12.6 C 1 17.2 7 22.6 11.2 19 L 12.6 17.6";
pub const IMAGE: &str = "R 3 4 18 16 3 O 8.5 9.5 1.6 M 4 17.5 L 9.5 13 L 13 16 L 16.5 12 L 20.4 16";
pub const PAGE: &str = "M 5 3 L 14 3 L 19 8 L 19 21 L 5 21 Z M 14 3 L 14 8 L 19 8";
pub const WIFI: &str = "A 12 19 4.6 -135 -45 A 12 19 9.4 -135 -45 A 12 19 14.2 -135 -45 O 12 18.6 0.7";
pub const BLUETOOTH: &str = "M 6.6 7.6 L 17 16.4 L 12 21 L 12 3 L 17 7.6 L 6.6 16.4";
pub const AIRPLANE: &str = "M 12 2.8 C 13.2 2.8 13.8 4 13.8 5.4 L 13.8 9.2 L 21 13.6 L 21 15.6 L 13.8 13.4 L 13.8 17.8 L 16.2 19.6 L 16.2 21 L 12 20 L 7.8 21 L 7.8 19.6 L 10.2 17.8 L 10.2 13.4 L 3 15.6 L 3 13.6 L 10.2 9.2 L 10.2 5.4 C 10.2 4 10.8 2.8 12 2.8 Z";
pub const HOTSPOT: &str = "O 12 12 1.4 A 12 12 5 -50 50 A 12 12 5 130 230 A 12 12 9 -50 50 A 12 12 9 130 230";
pub const ACCESS: &str = "O 12 4.6 1.8 M 4.4 8.8 L 10 10.2 L 14 10.2 L 19.6 8.8 M 10 10.2 L 10 14.6 L 8 21 M 14 10.2 L 14 14.6 L 16 21 M 10 14.6 L 14 14.6";
pub const SUN: &str = "O 12 12 4 M 12 2.6 L 12 4.6 M 12 19.4 L 12 21.4 M 2.6 12 L 4.6 12 M 19.4 12 L 21.4 12 M 5.4 5.4 L 6.8 6.8 M 17.2 17.2 L 18.6 18.6 M 5.4 18.6 L 6.8 17.2 M 17.2 6.8 L 18.6 5.4";
pub const NIGHT: &str = "A 12 12 4 90 270 Z M 12 3 L 12 5 M 12 19 L 12 21 M 3 12 L 5 12 M 5.6 5.6 L 7 7 M 5.6 18.4 L 7 17 M 16 8 L 20 8 M 16 12 L 21 12 M 16 16 L 20 16";
pub const MOON: &str = "M 10 3.6 C 8.4 9.6 13.6 15.6 20.2 14.2 C 18.8 18.2 15.4 20.6 11.6 20.6 C 6.6 20.6 3 16.8 3 12 C 3 8 5.8 4.6 10 3.6 Z";
pub const LEAF: &str = "M 5 19 L 13 11 M 6.6 17.4 C 2.6 10 9 4 20 4 C 20.6 15 14 21.4 6.6 17.4 Z";
pub const GAUGE: &str = "A 12 14 8.6 -200 20 M 12 14 L 15.6 9";
pub const BOLT: &str = "M 13.4 3 L 5.6 13.4 L 11.4 13.4 L 10.4 21 L 18.4 10.4 L 12.6 10.4 Z";
pub const MIC: &str = "R 9 3 6 11 3 M 5.4 11.4 C 5.4 20 18.6 20 18.6 11.4 M 12 17.8 L 12 21 M 8.6 21 L 15.4 21";
pub const MIC_OFF: &str =
    "R 9 3 6 11 3 M 5.4 11.4 C 5.4 20 18.6 20 18.6 11.4 M 12 17.8 L 12 21 M 8.6 21 L 15.4 21 M 4 3.4 L 20 19.4";
pub const TARGET: &str = "O 12 12 9 O 12 12 4.6 O 12 12 0.6";
pub const CUP: &str = "M 4 9 L 17 9 L 17 14 C 17 17.6 15 20 11.6 20 L 9.4 20 C 6 20 4 17.6 4 14 Z M 17 10.4 C 21.6 9.6 21.6 16 16.6 15.6 M 8 3.4 L 8 5.8 M 13 3.4 L 13 5.8";
pub const CLOUD: &str =
    "M 7 18.5 C 1.6 18.5 1.4 11.1 6 10.9 C 6.4 3.9000000000000004 14.6 2.5 16 8.7 C 21.8 8.3 22.4 18.5 17.4 18.5 Z";
pub const RAIN: &str = "M 7 15 C 1.6 15 1.4 7.6 6 7.4 C 6.4 0.40000000000000036 14.6 -1 16 5.199999999999999 C 21.8 4.800000000000001 22.4 15 17.4 15 Z M 8 18.4 L 7 21.6 M 12.4 18.4 L 11.4 21.6 M 16.8 18.4 L 15.8 21.6";
pub const SNOW: &str = "M 7 15 C 1.6 15 1.4 7.6 6 7.4 C 6.4 0.40000000000000036 14.6 -1 16 5.199999999999999 C 21.8 4.800000000000001 22.4 15 17.4 15 Z O 7.6 19 0.6 O 12 21.4 0.6 O 16.4 19 0.6";
pub const STORM: &str = "M 7 15 C 1.6 15 1.4 7.6 6 7.4 C 6.4 0.40000000000000036 14.6 -1 16 5.199999999999999 C 21.8 4.800000000000001 22.4 15 17.4 15 Z M 12.8 13.4 L 9.8 17.8 L 13.6 17.8 L 11 22";
pub const FOG: &str = "M 4 7 L 16 7 M 8 11 L 20.5 11 M 3.5 15 L 15 15 M 7 19 L 18 19";
pub const DESKTOP: &str = "R 3 4 18 12.6 2.4 M 12 16.6 L 12 20.4 M 8 20.4 L 16 20.4";
pub const DOCK: &str = "R 3 4 18 16 2.6 M 7.6 16.2 L 16.4 16.2";
pub const POWER: &str = "M 12 3.5 L 12 11.5 M 7.5 6.8 C 5.4 8.2 4 10.5 4 13 C 4 17.4 7.6 21 12 21 C 16.4 21 20 17.4 20 13 C 20 10.5 18.6 8.2 16.5 6.8";
pub const LOCK: &str = "R 5 10.5 14 10 2.2 M 8 10.5 L 8 8 C 8 5.6 9.8 3.8 12 3.8 C 14.2 3.8 16 5.6 16 8 L 16 10.5";
pub const SEARCH: &str = "O 10.6 10.6 6.4 M 15.4 15.4 L 20.4 20.4";
pub const RELOAD: &str = "A 12 12 7.6 -40 270 M 18.4 3.6 L 18.2 7.6 L 14.2 7.4";
pub const OPEN: &str = "M 13.6 4.4 L 19.6 4.4 L 19.6 10.4 M 19.6 4.4 L 11 13 M 10 5 L 6.6 5 C 5.4 5 4.4 6 4.4 7.2 L 4.4 17.4 C 4.4 18.6 5.4 19.6 6.6 19.6 L 16.8 19.6 C 18 19.6 19 18.6 19 17.4 L 19 14";
pub const BOT: &str = "R 4 8 16 11.6 3.6 M 12 8 L 12 5.2 O 12 4 1.2 M 9 12.6 L 9 15 M 15 12.6 L 15 15 M 1.6 12.4 L 1.6 15.4 M 22.4 12.4 L 22.4 15.4";
pub const RECORD: &str = "O 12 12 8.4 O 12 12 3";
pub const HOME: &str =
    "M 3.6 11.4 L 12 4 L 20.4 11.4 M 6 9.6 L 6 19.6 L 18 19.6 L 18 9.6 M 10 19.4 L 10 14 L 14 14 L 14 19.4";
pub const DOWNLOAD: &str = "M 12 3.6 L 12 14.6 M 7.4 10.4 L 12 15 L 16.6 10.4 M 4 19.6 L 20 19.6";
pub const VIDEO: &str = "R 3 5 18 14 2.6 M 10 9 L 15 12 L 10 15 Z";
pub const DRIVE: &str = "R 3 6 18 12 2.6 M 3.4 13 L 20.6 13 M 16.8 15.5 L 17 15.5";
pub const STAR: &str =
    "M 12 3.4 L 14.6 9 L 20.6 9.7 L 16.2 13.9 L 17.3 19.9 L 12 17 L 6.7 19.9 L 7.8 13.9 L 3.4 9.7 L 9.4 9 Z";
pub const HISTORY: &str = "O 12 12 8.4 M 12 7.4 L 12 12.2 L 15.4 14";
pub const SIDEBAR: &str = "R 3 4.4 18 15.2 2.8 M 9.4 4.6 L 9.4 19.4";
pub const PANES: &str = "R 3 4.4 18 15.2 2.8 M 12 4.6 L 12 19.4";
pub const EYE: &str = "M 2.6 12 C 6.6 4.6 17.4 4.6 21.4 12 C 17.4 19.4 6.6 19.4 2.6 12 Z O 12 12 2.8";
pub const PLUS: &str = "M 12 5 L 12 19 M 5 12 L 19 12";
pub const MINUS: &str = "M 5 12 L 19 12";
pub const SQUARE: &str = "R 5.4 5.4 13.2 13.2 2";
pub const SQUARES: &str = "R 4.4 8 11.6 11.6 2 M 8.6 5 L 17 5 C 18.4 5 19.4 6 19.4 7.4 L 19.4 15.6";
// Plné tvary
pub const SHEET: &str = "M 4 2 L 14 2 L 20 8 L 20 22 L 4 22 Z";
pub const FOLD: &str = "M 14 2 L 14 8 L 20 8 Z";
pub const PREV: &str = "M 11.6 6.4 L 11.6 17.6 L 3 12 Z M 21 6.4 L 21 17.6 L 12.4 12 Z";
pub const NEXT: &str = "M 12.4 6.4 L 12.4 17.6 L 21 12 Z M 3 6.4 L 3 17.6 L 11.6 12 Z";
pub const PLAY: &str = "M 6.5 4.5 L 6.5 19.5 L 19 12 Z";
pub const PAUSE: &str = "R 5 3.5 5 17 1 R 14 3.5 5 17 1";
pub const HEART: &str =
    "M 12 20.5 C 1 13 2.5 4.5 7.6 4.5 C 10 4.5 11.4 6 12 7.6 C 12.6 6 14 4.5 16.4 4.5 C 21.5 4.5 23 13 12 20.5 Z";

pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    Curve([f32; 6]),
    Close,
}

pub fn parse(path: &str) -> Vec<Seg> {
    let mut it = path.split_ascii_whitespace();
    let mut out = Vec::new();
    while let Some(op) = it.next() {
        let mut n = || it.next().and_then(|t| t.parse::<f32>().ok()).expect("chybné číslo v ikone");
        match op {
            "M" => out.push(Seg::Move(n(), n())),
            "L" => out.push(Seg::Line(n(), n())),
            "C" => out.push(Seg::Curve([n(), n(), n(), n(), n(), n()])),
            "Z" => out.push(Seg::Close),
            "O" => {
                arc(&mut out, n(), n(), n(), 0.0, 360.0);
                out.push(Seg::Close);
            }
            "A" => arc(&mut out, n(), n(), n(), n(), n()),
            "R" => {
                let (x, y, w, h, r) = (n(), n(), n(), n(), n());
                let k = r * 0.4477; // vzdialenosť riadiaceho bodu od rohu
                let (x2, y2) = (x + w, y + h);
                out.push(Seg::Move(x + r, y));
                out.push(Seg::Line(x2 - r, y));
                out.push(Seg::Curve([x2 - k, y, x2, y + k, x2, y + r]));
                out.push(Seg::Line(x2, y2 - r));
                out.push(Seg::Curve([x2, y2 - k, x2 - k, y2, x2 - r, y2]));
                out.push(Seg::Line(x + r, y2));
                out.push(Seg::Curve([x + k, y2, x, y2 - k, x, y2 - r]));
                out.push(Seg::Line(x, y + r));
                out.push(Seg::Curve([x, y + k, x + k, y, x + r, y]));
                out.push(Seg::Close);
            }
            _ => panic!("neznámy príkaz ikony {op}"),
        }
    }
    out
}

fn arc(out: &mut Vec<Seg>, cx: f32, cy: f32, r: f32, from: f32, to: f32) {
    let n = ((to - from).abs() / 45.0).ceil();
    let step = (to - from).to_radians() / n;
    let k = 4.0 / 3.0 * (step / 4.0).tan() * r;
    let mut a = from.to_radians();
    out.push(Seg::Move(cx + r * a.cos(), cy + r * a.sin()));
    for _ in 0..n as u32 {
        let b = a + step;
        let (x0, y0) = (cx + r * a.cos(), cy + r * a.sin());
        let (x1, y1) = (cx + r * b.cos(), cy + r * b.sin());
        out.push(Seg::Curve([x0 - k * a.sin(), y0 + k * a.cos(), x1 + k * b.sin(), y1 - k * b.cos(), x1, y1]));
        a = b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_icons_parse_inside_grid() {
        for p in [
            MUSIC, GLOBE, BELL, RELOAD, OPEN, RECORD, FOLDER, CLIPBOARD, GRID, SLIDERS, DOTS, HEADSET, GEAR, PALETTE,
            SPEAKER, INFO, PREV, NEXT, PLAY, PAUSE, HEART, PIN, TRASH, CLOSE, CHECK, LEFT, RIGHT, TEXT, LINK, IMAGE,
            PAGE, SHEET, FOLD, WIFI, BLUETOOTH, AIRPLANE, HOTSPOT, ACCESS, SUN, NIGHT, MOON, LEAF, GAUGE, BOLT, MIC, MIC_OFF, SEARCH, POWER, LOCK, TARGET, CUP,
            CLOUD, RAIN, SNOW, STORM, FOG, DESKTOP, BOT, UP, DOWN, HOME, DOWNLOAD, VIDEO, DRIVE, STAR, HISTORY,
            SIDEBAR, PANES, EYE, PLUS, MINUS, SQUARE, SQUARES, MOUSE, PHONE, GAMEPAD,
        ] {
            let segs = parse(p);
            assert!(matches!(segs[0], Seg::Move(..)));
            for s in &segs {
                if let Seg::Move(x, y) | Seg::Line(x, y) | Seg::Curve([_, _, _, _, x, y]) = s {
                    assert!((0.0..=24.0).contains(x) && (0.0..=24.0).contains(y), "{p}");
                }
            }
        }
    }
}
