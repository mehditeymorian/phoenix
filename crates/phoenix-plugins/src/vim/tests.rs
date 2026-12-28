use super::*;

/// An editor as small as possible. `|` marks the caret.
struct Pad {
    vim: Vim,
    text: String,
    anchor: usize,
    head: usize,
    clipboard: String,
    host: Vec<Host>,
}

impl Pad {
    fn new(text: &str) -> Self {
        let head = text.find('|').expect("a caret");
        Self { vim: Vim::default(), text: text.replacen('|', "", 1), anchor: head, head, clipboard: String::new(), host: Vec::new() }
    }
    fn keys(&mut self, keys: &str) -> &mut Self {
        for key in split_keys(keys, "\\") {
            let text = self.text.clone();
            let clipboard = self.clipboard.clone();
            let view = View { text: &text, anchor: self.anchor, head: self.head, first: 0, rows: 20, clipboard: &|| clipboard.clone(), indent: "  " };
            match self.vim.key(&key, view) {
                Some(step) => {
                    if let Some((range, new)) = step.edit { self.text.replace_range(range, &new) }
                    (self.anchor, self.head) = (step.anchor, step.head);
                    for host in step.host {
                        if let Host::Copy(text) = &host { self.clipboard = text.clone() }
                        self.host.push(host);
                    }
                }
                None => {
                    let typed = match key.as_str() { "<CR>" => "\n", "<Tab>" => "\t", k => k };
                    self.text.insert_str(self.head, typed);
                    self.head += typed.len();
                    self.anchor = self.head;
                }
            }
        }
        self
    }
    fn shown(&self) -> String {
        let mut text = self.text.clone();
        text.insert(self.head, '|');
        text
    }
}

#[track_caller]
fn check(before: &str, keys: &str, after: &str) {
    let mut pad = Pad::new(before);
    pad.keys(keys);
    assert_eq!(pad.shown(), after, "{keys} on {before:?}");
    assert!(pad.vim.keys.is_empty(), "{keys} left {:?} waiting", pad.vim.keys);
}

#[test]
fn moves() {
    check("|one two", "w", "one |two");
    check("|a.b c", "w", "a|.b c");
    check("|a.b c", "W", "a.b |c");
    check("one\n\n|two", "b", "one\n|\ntwo");
    check("|one two three", "2e", "one tw|o three");
    check("one tw|o", "ge", "on|e two");
    check("|abc\nd\nefg\n", "$jj", "abc\nd\nef|g\n");
    check("ab|c\nd\nefg\n", "jj", "abc\nd\nef|g\n");
    check("|a\nb\nc\n", "G", "a\nb\n|c\n");
    check("a\nb\n|c", "gg", "|a\nb\nc");
    check("|a\n  b\nc", "2G", "a\n  |b\nc");
    check("|a(b[c]d)e", "%", "a(b[c]d|)e");
    check("a(b|[c]d)e", "%", "a(b[c|]d)e");
    check("|a,b,c", "2f,", "a,b|,c");
    check("|a,b,c", "t,;", "a,|b,c");
    check("a,b,|c", "2F,,", "a,b|,c");
    check("|a\nb\n\nc", "}", "a\nb\n|\nc");
    check("|foo bar foo", "*", "foo bar |foo");
    check("|x Foo foo", "/foo<CR>", "x |Foo foo");
    check("|x Foo foo", "/foo<CR>n", "x Foo |foo");
    check("|x Foo foo", "/foo<CR>nn", "x |Foo foo");
    check("a b| b", "?b<CR>", "a |b b");
    check("|é ü", "l", "é| ü");
    check("one |two", "ma0`a", "one |two");
    check("|a", "j", "|a");
}

#[test]
fn deletes_and_changes() {
    check("one |two three", "dw", "one |three");
    check("one |two\nthree", "dw", "one| \nthree");
    check("|one two three", "d2w", "|three");
    check("|one two three", "2dw", "|three");
    check("one |two three", "cwX<Esc>", "one |X three");
    check("one tw|o x", "cwX<Esc>", "one tw|X x");
    check("a\n|b\nc\n", "dd", "a\n|c\n");
    check("a\n|b", "dd", "|a");
    check("a\n|b\nc\n", "ddp", "a\nc\n|b\n");
    check("|a\nb\nc\nd\n", "2dd", "|c\nd\n");
    check("|a\nb\nc\n", "dj", "|c\n");
    check("a\nb\n|c\n", "dgg", "|");
    check("one t|wo", "D", "one| t".replace("| t", " |t").as_str());
    check("one t|wo", "CX<Esc>", "one t|X");
    check("  a|b\nc", "ccx<Esc>", "  |x\nc");
    check("|abc", "xx", "|c");
    check("ab|c", "X", "a|c");
    check("a(b, |c)d", "di(", "a(|)d");
    check("a(b, |c)d", "da(", "a|d");
    check("f {\n  |a\n  b\n}", "di{", "f {\n|}");
    check("say \"a |b\" now", "ci\"x<Esc>", "say \"|x\" now");
    check("|say \"a b\" now", "da\"", "say |now");
    check("one t|wo three", "daw", "one |three");
    check("one t|wo", "daw", "on|e");
    check("<a><b>x|y</b></a>", "dit", "<a><b>|</b></a>");
    check("<a><b>x|y</b></a>", "d2at", "|");
    check("a\nb|\n\nc\n", "dap", "|c\n");
    check("a|bc.d", "dt.", "a|.d");
    check("|foo x bar", "d/bar<CR>", "|bar");
    check("a |b", "rX", "a |X");
    check("|abcd", "3rx", "xx|xd");
    check("|abC", "3~", "AB|c");
    check("|one\n  two\nthree", "3J", "one two| three");
    check("x |07 y", "3<C-a>", "x 1|0 y");
    check("x |5", "7<C-x>", "x -|2");
    check("|ab cd", "gUiw", "|AB cd");
    check("|ab\ncd\n", "gUU", "|AB\ncd\n");
    check("|a\nb\nc\n", ">j", "  |a\n  b\nc\n");
    check("    |a", "<lt><lt>", "  |a");
}

#[test]
fn inserts() {
    check("|b", "iX<Esc>", "|Xb");
    check("|b", "aX<Esc>", "b|X");
    check("a |b c", "IX<Esc>", "|Xa b c");
    check("  |a {\n}", "ox<Esc>", "  a {\n    |x\n}");
    check("  |a", "Ox<Esc>", "  |x\n  a");
    check("|", "3ix<Esc>", "xx|x");
    check("|a", "2ox<Esc>", "a\nx\n|x");
    let mut pad = Pad::new("|");
    pad.vim.read_rc("\" mine\nlet mapleader = \" \"\ninoremap jk <Esc>\nnnoremap <leader>w :w<CR>\nnmap Q :action Find Usages<CR>\nset number");
    pad.keys("iabjk");
    assert_eq!((pad.shown().as_str(), pad.vim.mode), ("a|b", Mode::Normal));
    pad.keys(" wQ");
    assert_eq!(pad.host, [Host::Save, Host::Command("Find Usages".into())]);
}

#[test]
fn copies_and_pastes() {
    check("|one two", "yiwwP", "one on|etwo");
    check("|a\nb\n", "yyjp", "a\nb\n|a\n");
    check("|a\nb\n", "\"xyyj\"xP", "a\n|a\nb\n");
    check("|a b", "yiw\"_dwP", "|ab");
    check("|a b c", "yiwwviwp", "a |a c");
    check("|a", "yyp", "a\n|a");
    check("|ab", "xp", "b|a");
    check("|a\nb\n", "\"qyyj\"Qyy\"qp", "a\nb\n|a\nb\n");
    // Copied in another program after the last copy here.
    let mut pad = Pad::new("|x y z");
    pad.keys("yiw");
    assert_eq!(pad.clipboard, "x");
    pad.clipboard = "Z".into();
    pad.keys("P");
    assert_eq!(pad.shown(), "|Zx y z");
    // What is deleted here afterwards comes first again.
    pad.keys("wdiwP");
    assert_eq!(pad.shown(), "Zx |y z");
    assert_eq!(pad.clipboard, "Z");
}

#[test]
fn selects() {
    let mut pad = Pad::new("one |two three");
    pad.keys("ve");
    assert_eq!((pad.anchor, pad.head), (4, 7));
    pad.keys("ob");
    assert_eq!((pad.anchor, pad.head), (7, 0));
    pad.keys("<Esc>");
    assert_eq!((pad.anchor, pad.head), (0, 0));
    check("one |two three", "viwd", "one | three");
    check("|a\nb\nc\n", "Vjd", "|c\n");
    check("a|bc", "vlUx", "a|C");
    check("|a\nb\nc", "VjJ", "a| b\nc");
    check("|ab cd", "vlcX<Esc>", "|X cd");
    check("a |b", "v$y0P", "|ba b");
    // Dragging with the mouse starts a selection too.
    let mut pad = Pad::new("|one two");
    (pad.anchor, pad.head) = (0, 3);
    pad.keys("d");
    assert_eq!(pad.shown(), "| two");
}

#[test]
fn repeats() {
    check("|a b c d", "dw..", "|d");
    check("|one two", "cwX<Esc>w.", "X |X");
    check("|a\nb\nc\n", "A;<Esc>j.j.", "a;\nb;\nc|;\n");
    check("|abcdef", "vld.", "|ef");
    check("|a b c d e", "dw2.", "|d e");
    check("|1\n1\n1\n", "qaA!<Esc>jq2@a", "1!\n1!\n1!|\n".replace("1!|", "1|!").as_str());
    check("|a\nb\n", "qwIx<Esc>jq@w", "xa\n|xb\n");
}

#[test]
fn colon() {
    check("|a a\na a\n", ":s/a/b/<CR>", "|b a\na a\n");
    check("|a a\na a\n", ":%s/a/b/g<CR>", "b b\n|b b\n");
    check("|x1 y2", ":s/\\([a-z]\\)\\(\\d\\)/\\2\\1/g<CR>".replace("\\(", "(").replace("\\)", ")").as_str(), "|1x 2y");
    check("|a\nb\nc\nd\n", ":2,3d<CR>", "a\n|d\n");
    check("|a\nb\nc\nd\n", "Vj:d<CR>", "|c\nd\n");
    check("|a\nb\nc\n", ":3<CR>", "a\nb\n|c\n");
    check("|a A a", ":s/a/b/g<CR>", "|b A b");
    check("|a A a", ":s/a/b/gi<CR>", "|b b b");
    check("|c\na\nb", ":sort<CR>", "|a\nb\nc");
    check("|a1\nb\na2\n", ":g/a/d<CR>", "|b\n");
    check("|a/b", ":s#/#.#<CR>", "|a.b");
    let mut pad = Pad::new("|x");
    pad.keys(":wq<CR>:e src/a.go<CR>zz3ugd");
    assert_eq!(pad.host, [Host::Save, Host::Close, Host::Open("src/a.go".into()), Host::Scroll('z'), Host::Undo, Host::Undo, Host::Undo, Host::Command("Go to Declaration".into())]);
}

#[test]
fn never_breaks() {
    // Any keys on any text: the caret stays inside, on a whole character, and nothing panics.
    let keys = ["d", "c", "y", "w", "b", "e", "i", "a", "(", "{", "\"", "p", "P", "x", "J", "v", "V", "G", "g", "$", "0", "j", "k", "l", "h", "f", "t", ";", ",", "%", "2", "9", ".", "<Esc>", "<CR>", "o", "O", "u", "~", ">", "<lt>", "r", "é", "/", ":", "s", "*", "#", "n", "}", "<BS>", "<C-a>", "<C-d>", "q", "@", "m", "'", "D", "C", "S", "X", "Y", "U"];
    let mut seed = 7u64;
    let mut next = |n: usize| { seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407); (seed >> 33) as usize % n };
    for text in ["|", "|\n", "é|ü (a \"b\" {c})\n\n  x1\n", "|<a>é</a>\n\tb 12\n\n\n", "a\n|b"] {
        for _ in 0..400 {
            let mut pad = Pad::new(text);
            let run: String = (0..40).map(|_| keys[next(keys.len())]).collect();
            pad.keys(&run);
            assert!(pad.head <= pad.text.len() && pad.text.is_char_boundary(pad.head) && pad.text.is_char_boundary(pad.anchor.min(pad.text.len())), "{run}");
        }
    }
}
