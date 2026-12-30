use super::*;
use serde_json::json;
use std::{
    cell::RefCell,
    io::Read,
    net::TcpListener,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

// ---------------------------------------------------------------- fixtures

const CSV: &str = "Book Id,Title,Author,ISBN13,My Rating,Number of Pages,Date Read,Exclusive Shelf,Bookshelves,Read Count,Publisher,Year Published,Original Publication Year,Date Added\n\
1,Dune,Frank Herbert,\"=\"\"9780441172719\"\"\",5.0,604,2023/04/09,read,\"sci-fi, favs\",1,Ace,1990,1965,2023/01/01\n\
2,Dune Messiah,Frank Herbert,\"=\"\"\"\"\",4.0,331,2024/02/11,read,,1,,,,\n\
3,The Martian,Andy Weir,\"=\"\"9780553418026\"\"\",0.0,369,,to-read,,0,,,,\n\
4,Piranesi,Susanna Clarke,\"=\"\"\"\"\",,,,currently-reading,,0,,,,\n\
5,Undated,Zed Author,,3.0,100,,read,,,,,,\n";

/// `unwrap_err().to_string()` without needing `Debug` on the Ok type.
trait ErrStr {
    fn err_str(self) -> String;
}
impl<T> ErrStr for Res<T> {
    fn err_str(self) -> String {
        match self {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.to_string(),
        }
    }
}

static N: AtomicUsize = AtomicUsize::new(0);

/// A fresh scratch directory under the system temp dir.
fn tmp() -> PathBuf {
    let d = std::env::temp_dir().join(format!("exlibris-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    fs::create_dir_all(&d).unwrap();
    d
}

/// Writes `text` to a new CSV file and returns its path as a string.
fn file(text: &str) -> String {
    let p = tmp().join("books.csv");
    fs::write(&p, text).unwrap();
    p.display().to_string()
}

fn lib() -> String {
    file(CSV)
}

/// A fake network: `json` answers every JSON call (or fails if None), `text` every CSV fetch.
struct Fake {
    json: Option<Value>,
    text: Option<String>,
    calls: RefCell<Vec<String>>,
}

impl Fake {
    fn new(json: Option<Value>, text: Option<&str>) -> Fake {
        Fake { json, text: text.map(String::from), calls: RefCell::new(vec![]) }
    }
    fn none() -> Fake {
        Fake::new(None, None)
    }
    fn json(v: Value) -> Fake {
        Fake::new(Some(v), None)
    }
    fn last(&self) -> String {
        self.calls.borrow().last().cloned().unwrap_or_default()
    }
}

impl Net for Fake {
    fn json(&self, url: &str, params: &[(&str, &str)]) -> Res<Value> {
        self.calls.borrow_mut().push(format!("{url} {params:?}"));
        self.json.clone().ok_or_else(|| "boom".into())
    }
    fn text(&self, url: &str) -> Res<String> {
        self.calls.borrow_mut().push(url.to_string());
        self.text.clone().ok_or_else(|| "boom".into())
    }
}

/// Runs `args` through the whole CLI; returns (exit code, stdout, stderr).
fn cli(args: &[&str], net: &Fake) -> (i32, String, String) {
    let (mut out, mut err) = (vec![], vec![]);
    let argv = std::iter::once("exlibris").chain(args.iter().copied());
    let code = main_with(argv.map(Into::into).collect(), net, &mut || Ok(None), &mut out, &mut err);
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

/// Runs `args` and expects success.
fn ok(args: &[&str], net: &Fake) -> String {
    let (code, out, err) = cli(args, net);
    assert_eq!(code, 0, "stderr: {err}");
    out
}

/// Runs `args` and expects failure; returns stderr.
fn fails(args: &[&str], net: &Fake) -> String {
    let (code, _, err) = cli(args, net);
    assert_eq!(code, 1, "expected failure");
    err
}

fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap()
}

fn gibson() -> Value {
    json!({"docs": [{"title": "Neuromancer", "author_name": ["William Gibson"], "first_publish_year": 1984,
        "number_of_pages_median": 271, "isbn": ["0441569595", "9780441569595"], "publisher": ["Ace"]}]})
}

// ----------------------------------------------------------------- helpers

#[test]
fn small_helpers() {
    assert_eq!(clean_isbn("=\"9780441172719\""), "9780441172719");
    assert_eq!(clean_isbn("=\"\""), "");
    assert_eq!(year_of("2023/04/09"), Some(2023));
    assert_eq!((year_of(""), year_of("abc")), (None, None));
    assert_eq!(esc("<b a=\"1\">&"), "&lt;b a=&quot;1&quot;&gt;&amp;");
    assert_eq!(strip_bom("\u{feff}Title"), "Title");
    assert!(is_url("https://a.b") && is_url("http://a.b") && !is_url("a.csv"));
    assert_eq!(ctx::<(), _>(Err("bad"), "while x").err_str(), "while x: bad");
    assert_eq!(ctx(Ok::<_, String>(1), "x").unwrap(), 1);
}

#[test]
fn dates() {
    assert_eq!(ymd(0), "1970/01/01");
    assert_eq!(ymd(19723), "2024/01/01");
    assert_eq!(ymd(19782), "2024/02/29");
    assert_eq!(ymd(20088), "2024/12/31"); // month > 9 and leap-year rollover
    assert_eq!(parse_date("2024/02/29").unwrap(), "2024/02/29");
    for bad in ["2024-02-29", "2024/2/29", "", "abcd/02/29"] {
        assert!(parse_date(bad).is_err(), "{bad}");
    }
    assert!(parse_date(&today()).is_ok());
}

#[test]
fn local_path_rules() {
    assert_eq!(local(&Some("a.csv".into())).unwrap(), PathBuf::from("a.csv"));
    assert!(local(&Some("https://x.test/a.csv".into())).err_str().contains("not a URL"));
    assert!(local(&None).err_str().contains("no CSV"));
}

// -------------------------------------------------------------------- Book

fn book(csv_text: &str) -> Book {
    csv::Reader::from_reader(csv_text.as_bytes()).deserialize().next().unwrap().unwrap()
}

#[test]
fn numbers_may_be_floats_or_blank() {
    let h = "Title,Author,ISBN13,My Rating,Number of Pages,Date Read,Exclusive Shelf,Bookshelves\n";
    let b = book(&format!("{h}T,A,,4.0,,,read,\n"));
    assert_eq!((b.rating, b.pages), (Some(4), None));
    let b = book(&format!("{h}T,A,,3, 250 ,2022/01/02,read,\"x, y\"\n"));
    assert_eq!((b.rating, b.pages, b.year()), (Some(3), Some(250), Some(2022)));
}

#[test]
fn shelf_matching() {
    let b = book("Title,Author,ISBN13,My Rating,Number of Pages,Date Read,Exclusive Shelf,Bookshelves\nT,A,,1,1,,read,\"sci-fi, favs\"\n");
    assert!(b.on_shelf("read") && b.on_shelf("favs") && b.on_shelf("sci-fi"));
    assert!(!b.on_shelf("to-read") && !b.on_shelf("fantasy"));
    // A stale main-shelf name in Bookshelves must not count.
    let b = book("Title,Author,ISBN13,My Rating,Number of Pages,Date Read,Exclusive Shelf,Bookshelves\nT,A,,1,1,,read,to-read\n");
    assert!(!b.on_shelf("to-read"));
}

// ------------------------------------------------------------------- Table

#[test]
fn table_open_get_set() {
    let p = lib();
    let mut t = Table::open(Path::new(&p), false).unwrap();
    assert_eq!(t.rows.len(), 5);
    assert_eq!(t.get(0, "Title"), "Dune");
    assert_eq!(t.get(0, "No Such Column"), "");
    t.set(0, "Title", "Changed");
    t.set(0, "No Such Column", "ignored");
    assert_eq!(t.get(0, "Title"), "Changed");
}

#[test]
fn table_open_errors() {
    let missing = tmp().join("nope.csv");
    // A missing file is an error unless we may create it...
    assert!(Table::open(&missing, false).err_str().contains("nope.csv"));
    let t = Table::open(&missing, true).unwrap();
    assert!(t.rows.is_empty() && t.headers.contains(&"Title".to_string()));
    // ...but only "not found" is forgiven.
    let dir = tmp();
    assert!(Table::open(&dir, true).is_err());
    // Required columns, and ragged rows.
    let e = Table::open(Path::new(&file("Title,Author\nA,B\n")), false).err_str();
    assert!(e.contains("missing column ISBN13"), "{e}");
    let ragged = format!("{}\n1,2\n", REQUIRED.join(","));
    assert!(Table::open(Path::new(&file(&ragged)), false).is_err());
    assert!(Table::open(Path::new(&file("")), false).is_err());
}

#[test]
fn table_save_round_trips_and_reports_errors() {
    let p = lib();
    let t = Table::open(Path::new(&p), false).unwrap();
    t.save(Path::new(&p)).unwrap();
    let again = Table::open(Path::new(&p), false).unwrap();
    assert_eq!((again.headers, again.rows), (t.headers.clone(), t.rows.clone()));
    assert!(!Path::new(&p).with_extension("csv.tmp").exists());
    // Saving into a directory that doesn't exist fails cleanly.
    let bad = tmp().join("no-such-dir").join("books.csv");
    assert!(t.save(&bad).is_err());
}

#[test]
fn table_pick() {
    let p = lib();
    let t = Table::open(Path::new(&p), false).unwrap();
    assert_eq!(t.pick("martian").unwrap(), 2);
    assert_eq!(t.pick("DUNE").unwrap(), 0); // exact title beats the longer "Dune Messiah"
    assert_eq!(t.pick("9780441172719").unwrap(), 0); // ISBN
    assert_eq!(t.pick("=\"9780553418026\"").unwrap(), 2);
    assert!(t.pick("zzzz").err_str().contains("no book matches"));
    let e = t.pick("frank").err_str(); // two Herbert books
    assert!(e.contains("matches 2 books") && e.contains("Dune Messiah - Frank Herbert"), "{e}");
}

// -------------------------------------------------------------------- load

#[test]
fn load_from_file_url_and_errors() {
    let p = Some(lib());
    let books = load(&p, &Fake::none()).unwrap();
    assert_eq!(books.len(), 5);
    assert_eq!(books[0].isbn13, "9780441172719"); // cleaned
    // BOM at the start of the file is ignored.
    let bom = Some(file(&format!("\u{feff}{CSV}")));
    assert_eq!(load(&bom, &Fake::none()).unwrap().len(), 5);
    // A URL goes through the network.
    let net = Fake::new(None, Some(CSV));
    let url = Some("https://example.test/books.csv".to_string());
    assert_eq!(load(&url, &net).unwrap().len(), 5);
    assert_eq!(net.last(), "https://example.test/books.csv");
    // Failures.
    assert!(load(&url, &Fake::none()).is_err());
    assert!(load(&None, &Fake::none()).err_str().contains("no CSV"));
    assert!(load(&Some(tmp().join("nope.csv").display().to_string()), &Fake::none()).is_err());
    assert!(load(&Some(file("Title,Author\nA,B\n")), &Fake::none()).is_err());
}

// ---------------------------------------------------------- read commands

#[test]
fn list_filters() {
    let p = lib();
    let all = ok(&["--csv", &p, "list"], &Fake::none());
    assert!(all.contains("Dune") && all.ends_with("5 books\n"), "{all}");
    assert!(all.contains("★★★★★"));
    let read = ok(&["--csv", &p, "list", "--shelf", "read"], &Fake::none());
    assert!(read.ends_with("3 books\n") && !read.contains("Martian"));
    assert!(ok(&["--csv", &p, "list", "--shelf", "favs"], &Fake::none()).contains("1 books"));
    assert!(ok(&["--csv", &p, "list", "--year", "2024"], &Fake::none()).contains("Dune Messiah"));
    assert!(ok(&["--csv", &p, "list", "--rating", "5"], &Fake::none()).ends_with("1 books\n"));
    assert!(fails(&["list"], &Fake::none()).contains("exlibris: no CSV"));
}

#[test]
fn find_matches_title_or_author() {
    let p = lib();
    assert!(ok(&["--csv", &p, "find", "weir"], &Fake::none()).contains("The Martian"));
    assert!(ok(&["--csv", &p, "find", "DUNE"], &Fake::none()).ends_with("2 books\n"));
    assert!(ok(&["--csv", &p, "find", "nothing"], &Fake::none()).ends_with("0 books\n"));
}

#[test]
fn stats_summaries() {
    let p = lib();
    let s = ok(&["--csv", &p, "stats"], &Fake::none());
    assert!(s.contains("2023") && s.contains("2024") && s.contains("undated"), "{s}");
    assert!(s.contains("avg rating 4.00 over 3 rated books"), "{s}");
    assert!(s.contains("top authors:") && s.contains("  2  Frank Herbert"), "{s}");
    let y = ok(&["--csv", &p, "stats", "--year", "2023"], &Fake::none());
    assert!(y.contains("1 books") && !y.contains("2024"), "{y}");
    // No rated books: the average line is skipped.
    let unrated = file(&CSV.replace("5.0,604", "0.0,604").replace("4.0,331", "0.0,331").replace("3.0,100", "0.0,100"));
    assert!(!ok(&["--csv", &unrated, "stats"], &Fake::none()).contains("avg rating"));
}

// ------------------------------------------------------------------- site

#[test]
fn render_site_html() {
    let books = load(&Some(lib()), &Fake::none()).unwrap();
    let html = render_site("My <Books>", &books);
    assert!(html.contains("<title>My &lt;Books&gt;</title>"));
    let (cur, read, to) = (html.find("Currently reading (1)"), html.find("Read (3)"), html.find("To read (1)"));
    assert!(cur < read && read < to && cur.is_some());
    assert!(html.contains("isbn/9780441172719-M.jpg"));
    assert!(html.find("Dune Messiah") < html.find("Dune</b>")); // newest read first
    assert_eq!(html.matches("<img").count(), 2); // only books with an ISBN get a cover
    // Empty shelves are left out.
    assert!(!render_site("t", &[]).contains("<h2>"));
}

#[test]
fn site_command_writes_index_html() {
    let p = lib();
    let dir = tmp().join("out");
    let d = dir.display().to_string();
    let out = ok(&["--csv", &p, "site", "--out", &d, "--title", "Mine"], &Fake::none());
    assert!(out.contains("(5 books)"), "{out}");
    assert!(fs::read_to_string(dir.join("index.html")).unwrap().contains("<title>Mine</title>"));
    // Output path is a file, so the directory can't be created.
    let blocker = tmp().join("blocker");
    fs::write(&blocker, "x").unwrap();
    assert!(fails(&["--csv", &p, "site", "--out", &blocker.display().to_string()], &Fake::none()).contains("blocker"));
    // index.html is a directory, so the file can't be written.
    let clash = tmp();
    fs::create_dir(clash.join("index.html")).unwrap();
    assert!(fails(&["--csv", &p, "site", "--out", &clash.display().to_string()], &Fake::none()).contains("index.html"));
}

// ------------------------------------------------------------ write commands

#[test]
fn add_by_title_then_isbn_forms() {
    let p = file(&format!("{DEFAULT_HEADER}\n"));
    let net = Fake::json(gibson());
    let out = ok(&["--csv", &p, "add", "neuromancer", "--shelf", "currently-reading"], &net);
    assert_eq!(out, "added to currently-reading: Neuromancer - William Gibson\n");
    assert!(net.last().contains("search.json") && net.last().contains("(\"q\", \"neuromancer\")"), "{}", net.last());
    let t = Table::open(Path::new(&p), false).unwrap();
    assert_eq!(t.get(0, "ISBN13"), "=\"9780441569595\""); // first 13-digit ISBN from the result
    assert_eq!((t.get(0, "Publisher"), t.get(0, "Number of Pages"), t.get(0, "Year Published")), ("Ace", "271", "1984"));
    assert_eq!((t.get(0, "Exclusive Shelf"), t.get(0, "My Rating"), t.get(0, "Read Count")), ("currently-reading", "0", "0"));
    assert!(parse_date(t.get(0, "Date Added")).is_ok());
}

#[test]
fn add_by_isbn13_and_isbn10() {
    let (p, p2) = (file(&format!("{DEFAULT_HEADER}\n")), file(&format!("{DEFAULT_HEADER}\n")));
    let net = Fake::json(gibson());
    ok(&["--csv", &p, "add", "978-0-441-56959-5"], &net);
    assert!(net.last().contains("isbn:9780441569595"), "{}", net.last());
    assert_eq!(Table::open(Path::new(&p), false).unwrap().get(0, "Exclusive Shelf"), "to-read");
    ok(&["--csv", &p2, "add", "0441569595"], &net);
    assert!(net.last().contains("isbn:0441569595"));
    // 10-digit lookups take the 13-digit ISBN from the result.
    assert_eq!(Table::open(Path::new(&p2), false).unwrap().get(0, "ISBN13"), "=\"9780441569595\"");
}

#[test]
fn add_with_sparse_open_library_data() {
    let p = file(&format!("{DEFAULT_HEADER}\n"));
    ok(&["--csv", &p, "add", "mystery"], &Fake::json(json!({"docs": [{}]})));
    let t = Table::open(Path::new(&p), false).unwrap();
    assert_eq!((t.get(0, "Title"), t.get(0, "Author"), t.get(0, "ISBN13")), ("?", "?", ""));
    assert_eq!((t.get(0, "Publisher"), t.get(0, "Number of Pages")), ("", ""));
}

#[test]
fn add_errors() {
    let p = lib();
    let before = read(&p);
    // Duplicate by ISBN, and by title + author.
    let dune = json!({"docs": [{"title": "Dune", "author_name": ["Frank Herbert"], "isbn": ["9780441172719"]}]});
    assert!(fails(&["--csv", &p, "add", "dune"], &Fake::json(dune)).contains("already in the library"));
    let dup = json!({"docs": [{"title": "dune", "author_name": ["frank herbert"]}]});
    assert!(fails(&["--csv", &p, "add", "dune"], &Fake::json(dup)).contains("already in the library"));
    // Nothing found, network down, URL instead of file, nothing to write to.
    assert!(fails(&["--csv", &p, "add", "zzz"], &Fake::json(json!({"docs": []}))).contains("found nothing"));
    assert!(fails(&["--csv", &p, "add", "zzz"], &Fake::none()).contains("boom"));
    assert!(fails(&["--csv", "https://x.test/a.csv", "add", "x"], &Fake::none()).contains("not a URL"));
    assert!(fails(&["add", "x"], &Fake::none()).contains("no CSV"));
    assert_eq!(read(&p), before); // no failed command touched the file
    // The `--shelf` choices are enforced by the parser.
    assert_eq!(cli(&["--csv", &p, "add", "x", "--shelf", "read"], &Fake::none()).0, 2);
}

#[test]
fn add_creates_a_new_library_file() {
    let p = tmp().join("fresh.csv").display().to_string();
    ok(&["--csv", &p, "add", "neuromancer"], &Fake::json(gibson()));
    assert_eq!(Table::open(Path::new(&p), false).unwrap().rows.len(), 1);
}

#[test]
fn rate_sets_stars() {
    let p = lib();
    assert_eq!(ok(&["--csv", &p, "rate", "martian", "4"], &Fake::none()), "The Martian: rated 4\n");
    assert_eq!(Table::open(Path::new(&p), false).unwrap().get(2, "My Rating"), "4");
    assert_eq!(cli(&["--csv", &p, "rate", "martian", "6"], &Fake::none()).0, 2);
    assert!(fails(&["--csv", &p, "rate", "frank", "3"], &Fake::none()).contains("be more specific"));
}

#[test]
fn finish_marks_read() {
    let p = lib();
    let out = ok(&["--csv", &p, "finish", "martian", "--rating", "5", "--date", "2026/12/01"], &Fake::none());
    assert_eq!(out, "The Martian: finished 2026/12/01\n");
    let t = Table::open(Path::new(&p), false).unwrap();
    assert_eq!((t.get(2, "Exclusive Shelf"), t.get(2, "My Rating"), t.get(2, "Read Count")), ("read", "5", "1"));
    // Defaults: today's date, existing rating and read count kept.
    ok(&["--csv", &p, "finish", "messiah"], &Fake::none());
    let t = Table::open(Path::new(&p), false).unwrap();
    assert_eq!((t.get(1, "My Rating"), t.get(1, "Read Count")), ("4.0", "1"));
    assert!(parse_date(t.get(1, "Date Read")).is_ok());
    assert_eq!(cli(&["--csv", &p, "finish", "martian", "--date", "yesterday"], &Fake::none()).0, 2);
    assert!(fails(&["--csv", &p, "finish", "zzz"], &Fake::none()).contains("no book matches"));
}

#[test]
fn shelve_moves_books() {
    let p = lib();
    assert_eq!(ok(&["--csv", &p, "shelve", "piranesi", "to-read"], &Fake::none()), "Piranesi: moved to to-read\n");
    assert_eq!(Table::open(Path::new(&p), false).unwrap().get(3, "Exclusive Shelf"), "to-read");
    assert_eq!(cli(&["--csv", &p, "shelve", "piranesi", "read"], &Fake::none()).0, 2);
}

#[test]
fn unshelve_removes_custom_shelf() {
    let p = lib();
    assert_eq!(ok(&["--csv", &p, "unshelve", "dune", "favs"], &Fake::none()), "Dune: removed from favs\n");
    assert_eq!(Table::open(Path::new(&p), false).unwrap().get(0, "Bookshelves"), "sci-fi");
    assert!(fails(&["--csv", &p, "unshelve", "dune", "favs"], &Fake::none()).contains("not on shelf"));
    assert_eq!(cli(&["--csv", &p, "unshelve", "dune", "read"], &Fake::none()).0, 2);
}

#[test]
fn shelves_lists_counts() {
    let p = lib();
    let o = ok(&["--csv", &p, "shelves"], &Fake::none());
    assert!(o.contains("to-read") && o.contains("favs") && o.contains("sci-fi"), "{o}");
}

#[test]
fn rm_deletes_a_book() {
    let p = lib();
    assert_eq!(ok(&["--csv", &p, "rm", "martian"], &Fake::none()), "The Martian: deleted\n");
    assert_eq!(Table::open(Path::new(&p), false).unwrap().rows.len(), 4);
    assert!(fails(&["--csv", &p, "rm", "martian"], &Fake::none()).contains("no book matches"));
}

#[test]
fn write_commands_keep_every_other_column() {
    let p = lib();
    let before = Table::open(Path::new(&p), false).unwrap();
    ok(&["--csv", &p, "rate", "undated", "1"], &Fake::none());
    let after = Table::open(Path::new(&p), false).unwrap();
    assert_eq!(after.headers, before.headers);
    for (i, (a, b)) in after.rows.iter().zip(&before.rows).enumerate() {
        assert_eq!(i == 4, a != b, "row {i}"); // only the edited row changed
    }
}

// ------------------------------------------------------- Open Library reads

#[test]
fn search_marks_books_you_own() {
    let p = lib();
    let hits = json!({"docs": [
        {"title": "Dune", "author_name": ["Frank Herbert"], "first_publish_year": 1965, "isbn": ["9780441172719"]},
        {"title": "Piranesi", "author_name": ["Susanna Clarke"], "first_publish_year": 2020},
        {"title": "Other", "author_name": ["Someone"]},
        {}]});
    let net = Fake::json(hits.clone());
    let out = ok(&["--csv", &p, "search", "dune"], &net);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].starts_with("✓ Dune") && lines[0].contains("1965") && lines[0].ends_with("9780441172719"), "{out}");
    assert!(lines[1].starts_with("✓ Piranesi")); // owned by title + author
    assert!(lines[2].starts_with("  Other") && lines[2].contains(" - "));
    assert!(lines[3].contains('?'));
    assert!(net.last().contains("(\"limit\", \"10\")"));
    // Without a CSV nothing is marked, and the request is still made.
    let out = ok(&["search", "dune"], &Fake::json(hits));
    assert!(!out.contains('✓'));
    assert!(fails(&["search", "dune"], &Fake::none()).contains("boom"));
    assert_eq!(ok(&["search", "dune"], &Fake::json(json!({}))), ""); // no docs at all
}

#[test]
fn isbn_lookup() {
    let net = Fake::json(json!({"title": "Dune", "publish_date": "1987", "number_of_pages": 535, "publishers": ["Ace Books"]}));
    let out = ok(&["isbn", "978-0-441-17271-9"], &net);
    assert_eq!(out, "title:     Dune\npublished: 1987\npages:     535\npublisher: Ace Books\n");
    assert!(net.last().contains("/isbn/9780441172719.json"), "{}", net.last());
    assert_eq!(ok(&["isbn", "1"], &Fake::json(json!({}))), "title:     ?\npublished: ?\npages:     ?\npublisher: ?\n");
    assert!(fails(&["isbn", "1"], &Fake::none()).contains("boom"));
}

// ------------------------------------------------------------------ main_with

#[test]
fn argument_errors_and_help() {
    assert_eq!(cli(&["--bogus"], &Fake::none()).0, 2);
    assert_eq!(cli(&["--help"], &Fake::none()).0, 0);
    assert_eq!(cli(&["--version"], &Fake::none()).0, 0);
}

// ----------------------------------------------------------------- session

/// Runs a session over `input`; returns (exit code, stderr).
fn session(csv: &str, input: &[&str], out: &mut dyn Write) -> (i32, String) {
    let mut input = input.iter();
    let mut err = vec![];
    let args = ["exlibris", "--csv", csv].map(Into::into).to_vec();
    let code = main_with(args, &Fake::none(), &mut || Ok(input.next().map(|l| l.to_string())), out, &mut err);
    (code, String::from_utf8(err).unwrap())
}

#[test]
fn session_words() {
    for (line, expect) in [
        ("", &[][..]),
        ("  list  --shelf\t\"to read\" ", &["list", "--shelf", "to read"]),
        ("find ender's game", &["find", "ender's game"]),
        ("rate dune messiah 5", &["rate", "dune messiah", "5"]),
        ("rate \"dune messiah\" 5", &["rate", "dune messiah", "5"]),
        ("rate dune", &["rate", "dune"]),
        ("rate", &["rate"]),
        ("finish dune messiah --rating 4", &["finish", "dune messiah", "--rating", "4"]),
        ("find \"\"", &["find", ""]),
    ] {
        assert_eq!(words(line).unwrap(), expect, "{line}");
    }
    assert!(words("find \"dune").err_str().contains("closing"));
}

#[test]
fn session_runs_commands_until_quit() {
    let p = lib();
    let mut out = vec![];
    let input = ["", "rate dune messiah 2", "find \"oops", "bogus", "rm zzz", "find messiah", "quit", "rm piranesi"];
    let (code, err) = session(&p, &input, &mut out);
    let out = String::from_utf8(out).unwrap();
    assert_eq!(code, 0);
    assert!(out.contains(&p) && out.contains("Dune Messiah: rated 2") && out.contains("★★ "), "{out}");
    assert!(err.contains("closing") && err.contains("no book matches"), "{err}"); // and the session went on
    assert!(read(&p).contains("Piranesi")); // nothing runs after quit
}

#[test]
fn session_ends_at_end_of_input_or_a_closed_pipe() {
    assert!(ok(&[], &Fake::none()).contains("--csv"));
    // The greeting takes some writes; whichever write hits the closed pipe, the session stops quietly.
    struct ClosesAfterGreeting(bool);
    impl Write for ClosesAfterGreeting {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            self.0 = b.ends_with(b"\n") && b.windows(5).any(|w| w == b"leave");
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let p = lib();
    let mut out = ClosesAfterGreeting(false);
    assert_eq!(session(&p, &["list", "rm piranesi"], &mut out), (0, String::new()));
    assert!(out.0 && read(&p).contains("Piranesi"));
    out.flush().unwrap();
}

struct ClosedPipe;
impl Write for ClosedPipe {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_closed_pipe_is_not_an_error() {
    let p = lib();
    let mut err = vec![];
    let code = main_with(["exlibris", "--csv", p.as_str(), "list"].map(Into::into).to_vec(), &Fake::none(), &mut || Ok(None), &mut ClosedPipe, &mut err);
    assert_eq!((code, err.len()), (0, 0));
    ClosedPipe.flush().unwrap();
    // Any other write error is reported.
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("disk full"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let code = main_with(["exlibris", "--csv", p.as_str(), "list"].map(Into::into).to_vec(), &Fake::none(), &mut || Ok(None), &mut Full, &mut err);
    assert_eq!(code, 1);
    assert!(String::from_utf8(err).unwrap().contains("disk full"));
    Full.flush().unwrap();
}

// ------------------------------------------------------------- the real Web

/// Serves one canned HTTP reply per connection on a local port; returns its base URL.
fn serve(replies: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for reply in replies {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0u8; 4096]);
            let _ = s.write_all(reply.as_bytes());
        }
    });
    format!("http://{addr}")
}

fn http(status: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[test]
fn web_fetches_json_and_text() {
    let base = serve(vec![http("200 OK", "{\"a\":1}"), http("200 OK", "hello")]);
    assert_eq!(Web.json(&format!("{base}/x"), &[("q", "v")]).unwrap(), json!({"a": 1}));
    assert_eq!(Web.text(&format!("{base}/y")).unwrap(), "hello");
}

#[test]
fn web_reports_failures() {
    let base = serve(vec![http("404 Not Found", "no"), http("200 OK", "not json"), http("500 Oops", "no")]);
    assert!(Web.json(&format!("{base}/a"), &[]).err_str().contains("request failed"));
    assert!(Web.json(&format!("{base}/b"), &[]).err_str().contains("bad JSON"));
    assert!(Web.text(&format!("{base}/c")).err_str().contains("request failed"));
    // Nothing listening: bind a port, then close it.
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", l.local_addr().unwrap())
    };
    assert!(Web.text(&dead).is_err());
}

// ------------------------------------------------------------ error branches

/// Fails every write after the first `n`.
struct FailAfter(usize);
impl Write for FailAfter {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.0 == 0 {
            return Err(io::Error::other("closed"));
        }
        self.0 -= 1;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_failing_stdout_is_reported_by_every_command() {
    let net = Fake::json(json!({
        "docs": [{"title": "Dune", "author_name": ["x"], "isbn": ["1"]}],
        "title": "Dune", "publish_date": "1", "number_of_pages": 1, "publishers": ["a"]
    }));
    for k in 0..10 {
        for n in 0.. {
            let (p, d) = (lib(), tmp().display().to_string());
            let cmds: [Vec<&str>; 10] = [
                vec!["list"],
                vec!["find", "dune"],
                vec!["stats"],
                vec!["site", "--out", &d],
                vec!["add", "dune"],
                vec!["rate", "martian", "4"],
                vec!["finish", "martian"],
                vec!["shelve", "piranesi", "to-read"],
                vec!["search", "dune"],
                vec!["isbn", "1"],
            ];
            let mut args = vec!["exlibris", "--csv", &p];
            args.extend(&cmds[k]);
            let mut err = vec![];
            match main_with(args.into_iter().map(Into::into).collect(), &net, &mut || Ok(None), &mut FailAfter(n), &mut err) {
                0 => break, // enough writes allowed: the command finished
                code => assert_eq!((code, String::from_utf8(err).unwrap().contains("closed")), (1, true), "command {k}, n {n}"),
            }
        }
    }
}

#[test]
fn commands_report_a_missing_library() {
    let none = Fake::none();
    for args in [&["find", "x"][..], &["stats"], &["site"]] {
        assert!(fails(args, &none).contains("no CSV"), "{args:?}");
    }
    let gone = tmp().join("gone.csv").display().to_string();
    assert!(fails(&["--csv", &gone, "search", "x"], &Fake::json(json!({}))).contains("gone.csv"));
    for args in [&["rate", "x", "1"][..], &["finish", "x"], &["shelve", "x", "to-read"]] {
        // No file, a URL, and a missing file: each is reported.
        assert!(fails(args, &none).contains("no CSV"), "{args:?}");
        let mut with_url = vec!["--csv", "https://x.test/a.csv"];
        with_url.extend(args);
        assert!(fails(&with_url, &none).contains("not a URL"), "{args:?}");
        let mut with_gone = vec!["--csv", gone.as_str()];
        with_gone.extend(args);
        assert!(fails(&with_gone, &none).contains("gone.csv"), "{args:?}");
    }
    assert!(fails(&["--csv", &lib(), "shelve", "zzz", "to-read"], &none).contains("no book matches"));
    // `add` can't use a directory as its library.
    let dir = tmp().display().to_string();
    assert!(fails(&["--csv", &dir, "add", "x"], &Fake::json(gibson())).contains("exlibris-test"));
}

#[test]
fn saving_failures_leave_the_library_alone() {
    // The temp file can't be created because a directory is in the way.
    let p = lib();
    fs::create_dir(Path::new(&p).with_extension("csv.tmp")).unwrap();
    let before = read(&p);
    let net = Fake::json(gibson());
    for args in [&["add", "neuromancer"][..], &["rate", "martian", "4"], &["finish", "martian"], &["shelve", "piranesi", "to-read"], &["unshelve", "dune", "favs"], &["rm", "martian"]] {
        let mut a = vec!["--csv", p.as_str()];
        a.extend(args);
        assert!(fails(&a, &net).contains("books.csv"), "{args:?}");
    }
    assert_eq!(read(&p), before);
    // The final rename fails because the destination is a directory.
    let t = Table::open(Path::new(&lib()), false).unwrap();
    assert!(t.save(&tmp()).is_err());
}

#[test]
fn isbn_detection_accepts_check_digit_x_only() {
    let net = Fake::json(gibson());
    for (query, expect_isbn) in [("080442957X", true), ("080442957x", true), ("abcdefghij", false), ("12345678901", false)] {
        ok(&["--csv", &file(&format!("{DEFAULT_HEADER}\n")), "add", query], &net);
        assert_eq!(net.last().contains("isbn:"), expect_isbn, "{query}: {}", net.last());
    }
}
