//! Phase 8 M1 — mutation fuzz for the `dractui` input parser and
//! widget geometry (security review). Same shape as the
//! dracaccount/dracpkg/dracdo fuzzers: a small deterministic PRNG
//! mutates valid seed inputs and asserts nothing panics — the parser
//! may accept or reject, the widgets may clamp, but nothing may
//! crash.
//!
//! Run: `cargo test -p dractui --release --test fuzz_parsers`

use dractui::input::Parser;
use dractui::screen::Buffer;
use dractui::theme::Theme;
use dractui::widgets::{
    border, dialog, progress_bar, render_list, status_bar, text_view, ListItem, ListState, Rect,
    TextField,
};

struct Prng(u64);

impl Prng {
    fn next(&mut self) -> u64 {
        // xorshift64*.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
}

fn mutate(rng: &mut Prng, data: &mut Vec<u8>) {
    let n = 1 + (rng.next() % 8) as usize;
    for _ in 0..n {
        if data.is_empty() {
            data.push(rng.next() as u8);
            continue;
        }
        match rng.next() % 3 {
            0 => {
                let i = (rng.next() as usize) % data.len();
                data[i] ^= 1u8 << (rng.next() % 8);
            }
            1 => {
                let at = (rng.next() as usize) % (data.len() + 1);
                data.truncate(at);
            }
            _ => {
                let i = (rng.next() as usize) % (data.len() + 1);
                data.insert(i, rng.next() as u8);
            }
        }
    }
}

const GOOD_INPUT: &[u8] = b"\x1b[A\x1b[B\x1b[1;5C\x1b[11~\x1b[200~hello \xc3\xa9\xe2\x86\x92\x1bx\x03\x7f\x1bOP\x1b[5~\x1b[6~";

#[test]
fn fuzz_input_parser() {
    let mut rng = Prng(0xD8AC_7A11);
    for _ in 0..3000 {
        let mut data = GOOD_INPUT.to_vec();
        mutate(&mut rng, &mut data);
        let mut p = Parser::new();
        // Feed in two chunks: split sequences must not panic either.
        let split = (rng.next() as usize) % (data.len() + 1);
        let _ = p.feed(&data[..split]);
        let _ = p.feed(&data[split..]);
        let _ = p.flush();
    }
}

#[test]
fn fuzz_widget_geometry() {
    let mut rng = Prng(0x7A11_D8AC);
    let theme = Theme::dark();
    let items: Vec<ListItem> = (0..12)
        .map(|i| ListItem::with_hint(&format!("item {i}"), "hint"))
        .collect();
    let lines: Vec<String> = (0..40).map(|i| format!("line {i} — some text")).collect();
    for _ in 0..3000 {
        let w = (rng.next() % 90) as u16;
        let h = (rng.next() % 40) as u16;
        let x = (rng.next() % 10) as u16;
        let y = (rng.next() % 5) as u16;
        let rect = Rect::new(x, y, w, h);
        let mut buf = Buffer::new(w.max(1), h.max(1));
        let mut state = ListState {
            selected: (rng.next() % 20) as usize,
            offset: (rng.next() % 20) as usize,
        };
        // Navigation on random state must clamp, never panic.
        state.up();
        state.down(items.len());
        state.page_up((rng.next() % 10) as usize);
        state.page_down(items.len(), (rng.next() % 10) as usize);
        state.home();
        state.end(items.len());
        render_list(&mut buf, rect, &items, &mut state, &theme);
        border(&mut buf, rect, Some("title"), &theme);
        text_view(&mut buf, rect, &lines, (rng.next() % 50) as usize, &theme);
        status_bar(&mut buf, rect, "left", "right", &theme);
        progress_bar(&mut buf, rect, (rng.next() % 200) as f32 / 100.0, &theme);
        let _ = dialog(&mut buf, rect, "Confirm", &["line one", "line two"], &theme);
        let mut field = TextField::new("some text here");
        field.cursor = (rng.next() % 20) as usize;
        field.insert('x');
        field.backspace();
        field.delete();
        let _ = field.render(&mut buf, rect, &theme);
    }
}

#[test]
fn fuzz_text_field_random_edits() {
    let mut rng = Prng(0x1234_5678);
    let mut field = TextField::new("");
    for _ in 0..3000 {
        match rng.next() % 6 {
            0 => field.insert((rng.next() % 0x2e + 0x20) as u8 as char),
            1 => field.insert('é'),
            2 => field.backspace(),
            3 => field.delete(),
            4 => field.left(),
            _ => field.right(),
        }
        // Cursor must always stay inside the text.
        assert!(field.cursor <= field.len_chars());
    }
}
