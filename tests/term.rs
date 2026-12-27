//! The Run window's picture of a program's screen, without any program.
use kasi::term::{Term, crlf};

fn lines(n: std::ops::RangeInclusive<i32>) -> String {
    crlf(&n.map(|i| format!("line {i}\n")).collect::<String>())
}

#[test]
fn shows_the_end_and_wraps_to_fit() {
    let mut t = Term::for_programs();
    t.fit(4, 40);
    assert!(t.is_blank());
    t.clear();
    t.print(&lines(1..=3));
    assert_eq!(t.visible(), ["line 1", "line 2", "line 3"]);
    t.print(&lines(4..=300));
    assert_eq!(t.visible(), ["line 297", "line 298", "line 299", "line 300"]);
    t.print("0123456789abcdefghij");
    t.fit(3, 8);
    assert_eq!(t.visible(), ["01234567", "89abcdef", "ghij"]);
}
#[test]
fn a_new_size_keeps_every_word_and_colour() {
    // The terminal panel follows the window; its text is wrapped again, not cut.
    let long = "The quick brown fox jumps over the lazy dog and keeps on running through the field";
    let mut t = Term::default();
    t.fit(6, 100);
    t.clear();
    for i in 0..30 {
        t.print(&format!("\x1b[31m{i} {long}\x1b[0m\r\n"));
    }
    t.print("prompt> ");
    let squash = |v: Vec<String>| v.concat().replace(' ', "");
    let before = squash(t.visible());
    for cols in [40, 17, 100, 33, 250, 100] {
        t.reshape_now(6, cols);
        let v = t.visible();
        assert!(v.iter().any(|l| l.starts_with("prompt>")), "{cols}: {v:?}");
        assert!(v.len() <= 6);
    }
    let after = squash(t.visible());
    assert!(after.ends_with("prompt>") && before.ends_with("prompt>"));
    assert!(after.contains(&long.replace(' ', "")), "{after}");
    // Typing goes on right after the prompt.
    t.print("ls");
    assert!(t.visible().iter().any(|l| l == "prompt> ls"), "{:?}", t.visible());
}
#[test]
fn growing_does_not_move_the_prompt_away_from_the_program() {
    // Windows adds the new rows at the bottom; pulling old lines back in would shift everything.
    let mut t = Term::default();
    t.fit(4, 40);
    t.clear();
    t.print(&lines(1..=10));
    t.print("> ");
    t.reshape_now(10, 40);
    let v = t.visible();
    assert_eq!(v[..4], ["line 8", "line 9", "line 10", ">"]);
    assert!(v[4..].iter().all(|l| l.is_empty()));
}
#[test]
fn any_bytes_at_any_size() {
    let mut r = 0x9E37_79B9_7F4A_7C15u64;
    let mut n = |m: u64| { r ^= r << 13; r ^= r >> 7; r ^= r << 17; r % m };
    let bits = ["a", "word ", "\r\n", "\n", "\r", "\x08", "\t", "\x1b[2J", "\x1b[H", "\x1b[3J", "\x1b[5;7H", "\x1b[200;300H", "\x1b[K", "\x1b[31m", "\x1b[0m", "\x1b[?1049h", "\x1b[?1049l", "\x1b[2;4r", "\x1b[r", "\x1b[3S", "\x1b[2T", "日本", "é", "\x1b[7m", "\x1b7", "\x1b8", "\x1b[?25l", "\x1b[?25h", "\x1b[4L", "\x1b[2M"];
    for k in 0..400 {
        let mut t = if k % 2 == 0 { Term::for_programs() } else { Term::default() };
        for _ in 0..120 {
            match n(12) {
                0 => { let (a, b) = (2 + n(30) as u16, 10 + n(90) as u16); t.fit(a, b); }
                1 => { let (a, b) = (2 + n(30) as u16, 10 + n(90) as u16); t.reshape_now(a, b); }
                2 => t.look(n(40) as i32 - 20),
                3 => t.print(&lines(1..=n(40) as i32)),
                _ => t.print(bits[n(bits.len() as u64) as usize]),
            }
            let v = t.visible();
            assert!(!v.is_empty());
        }
    }
}
