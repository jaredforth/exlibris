//! exlibris: your reading library as a CSV file, plus a static-site generator.
//!
//! All logic lives here so it can be unit-tested; `main.rs` only wires up the
//! real network, the real stdout and the line editor.

use clap::{Parser, Subcommand};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    error::Error,
    fmt::Display,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
mod tests;

pub type Res<T> = Result<T, Box<dyn Error>>;

/// Where the interactive session gets its lines; `None` ends it.
pub type Lines<'a> = &'a mut dyn FnMut() -> Res<Option<String>>;

const OPEN_LIBRARY: &str = "https://openlibrary.org";
const SHELVES: [&str; 3] = ["to-read", "currently-reading", "read"];
const DEFAULT_HEADER: &str = "Book Id,Title,Author,ISBN13,My Rating,Publisher,Number of Pages,Year Published,Date Read,Date Added,Bookshelves,Exclusive Shelf,Read Count";
const REQUIRED: [&str; 8] = ["Title", "Author", "ISBN13", "My Rating", "Number of Pages", "Date Read", "Exclusive Shelf", "Bookshelves"];

/// Prefixes an error with what we were doing: "what: error".
fn ctx<T, E: Display>(r: Result<T, E>, what: &str) -> Res<T> {
    r.map_err(|e| format!("{what}: {e}").into())
}

// ---------------------------------------------------------------- network

/// The two network calls exlibris makes, so tests can swap in a fake.
pub trait Net {
    fn json(&self, url: &str, params: &[(&str, &str)]) -> Res<Value>;
    fn text(&self, url: &str) -> Res<String>;
}

/// The real network.
pub struct Web;

impl Web {
    fn fetch(url: &str, params: &[(&str, &str)]) -> Res<reqwest::blocking::Response> {
        let client = ctx(reqwest::blocking::Client::builder().user_agent("exlibris").build(), "http client")?;
        let resp = ctx(client.get(url).query(params).send(), "request failed")?;
        ctx(resp.error_for_status(), "request failed")
    }
}

impl Net for Web {
    fn json(&self, url: &str, params: &[(&str, &str)]) -> Res<Value> {
        ctx(Web::fetch(url, params)?.json(), "bad JSON")
    }
    fn text(&self, url: &str) -> Res<String> {
        ctx(Web::fetch(url, &[])?.text(), "bad response")
    }
}

// ------------------------------------------------------------------- data

#[derive(Deserialize)]
struct Book {
    #[serde(rename = "Title")]
    title: String,
    #[serde(rename = "Author")]
    author: String,
    #[serde(rename = "ISBN13")]
    isbn13: String,
    #[serde(rename = "My Rating", deserialize_with = "num")]
    rating: Option<u32>,
    #[serde(rename = "Number of Pages", deserialize_with = "num")]
    pages: Option<u32>,
    #[serde(rename = "Date Read")]
    date_read: String,
    #[serde(rename = "Exclusive Shelf")]
    shelf: String,
    #[serde(rename = "Bookshelves")]
    shelves: String,
}

/// Goodreads exports numbers like "4.0" (and leaves some blank).
fn num<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u32>, D::Error> {
    let s = String::deserialize(d)?;
    Ok(s.trim().parse::<f64>().ok().map(|n| n as u32))
}

impl Book {
    fn year(&self) -> Option<u32> {
        year_of(&self.date_read)
    }

    fn on_shelf(&self, s: &str) -> bool {
        // Bookshelves only holds custom shelves; the three main ones live in Exclusive Shelf.
        self.shelf == s || (!SHELVES.contains(&s) && self.shelves.split(',').any(|x| x.trim() == s))
    }
}

/// The CSV as raw cells, so writes keep every column Goodreads put there.
struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    /// With `create`, a missing file becomes an empty library.
    fn open(path: &Path, create: bool) -> Res<Table> {
        let name = path.display().to_string();
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => format!("{DEFAULT_HEADER}\n"),
            Err(e) => return Err(format!("{name}: {e}").into()),
        };
        let mut rd = csv::Reader::from_reader(strip_bom(&text).as_bytes());
        let headers: Vec<String> = ctx(rd.headers(), &name)?.iter().map(String::from).collect();
        if let Some(m) = REQUIRED.iter().find(|r| !headers.iter().any(|h| h == *r)) {
            return Err(format!("{name}: missing column {m}").into());
        }
        let mut rows = vec![];
        for r in rd.records() {
            rows.push(ctx(r, &name)?.iter().map(String::from).collect());
        }
        Ok(Table { headers, rows })
    }

    fn get(&self, row: usize, col: &str) -> &str {
        self.headers.iter().position(|h| h == col).map_or("", |c| &self.rows[row][c])
    }

    /// Columns the file doesn't have are skipped.
    fn set(&mut self, row: usize, col: &str, val: &str) {
        if let Some(c) = self.headers.iter().position(|h| h == col) {
            self.rows[row][c] = val.to_string();
        }
    }

    /// Write to a temp file, then rename, so a failed write can't truncate the library.
    fn save(&self, path: &Path) -> Res<()> {
        let tmp = path.with_extension("csv.tmp");
        ctx(self.write_via(&tmp, path), &path.display().to_string())
    }

    fn write_via(&self, tmp: &Path, path: &Path) -> Res<()> {
        let mut w = csv::Writer::from_path(tmp)?;
        for r in std::iter::once(&self.headers).chain(&self.rows) {
            w.write_record(r)?;
        }
        w.flush()?;
        fs::rename(tmp, path)?;
        Ok(())
    }

    /// The one row matching `q` (title, author or ISBN); an error if none or ambiguous.
    fn pick(&self, q: &str) -> Res<usize> {
        let q = q.to_lowercase();
        let isbn = clean_isbn(&q);
        let hits: Vec<usize> = (0..self.rows.len())
            .filter(|&i| {
                self.get(i, "Title").to_lowercase().contains(&q)
                    || self.get(i, "Author").to_lowercase().contains(&q)
                    || (!isbn.is_empty() && clean_isbn(self.get(i, "ISBN13")).eq_ignore_ascii_case(&isbn))
            })
            .collect();
        match hits.as_slice() {
            [i] => Ok(*i),
            [] => Err(format!("no book matches \"{q}\"").into()),
            _ => {
                let exact: Vec<usize> = hits.iter().copied().filter(|&i| self.get(i, "Title").to_lowercase() == q).collect();
                if let [i] = exact.as_slice() {
                    return Ok(*i);
                }
                let list: Vec<String> =
                    hits.iter().take(10).map(|&i| format!("  {} - {}", self.get(i, "Title"), self.get(i, "Author"))).collect();
                Err(format!("\"{q}\" matches {} books, be more specific:\n{}", hits.len(), list.join("\n")).into())
            }
        }
    }
}

// ---------------------------------------------------------------- helpers

fn is_url(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://")
}

fn strip_bom(s: &str) -> &str {
    s.trim_start_matches('\u{feff}')
}

fn local(src: &Option<String>) -> Res<PathBuf> {
    match src {
        Some(p) if !is_url(p) => Ok(PathBuf::from(p)),
        Some(_) => Err("write commands need a local CSV file, not a URL: edit it locally, then upload it".into()),
        None => Err("no CSV: pass --csv <file> or set GOODREADS_CSV".into()),
    }
}

/// UTC date for a day count since 1970-01-01, as YYYY/MM/DD.
fn ymd(days: i64) -> String {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}/{:02}/{:02}", yoe + era * 400 + (m <= 2) as i64, m, d)
}

fn today() -> String {
    ymd((SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() / 86400) as i64)
}

fn parse_date(s: &str) -> Result<String, String> {
    let b = s.as_bytes();
    if b.len() == 10 && b[4] == b'/' && b[7] == b'/' && year_of(s).is_some() {
        Ok(s.to_string())
    } else {
        Err("use YYYY/MM/DD".into())
    }
}

/// Goodreads writes ISBNs as ="9780441172719"
fn clean_isbn(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// Date Read is YYYY/MM/DD; the first 4 chars are the year.
fn year_of(date: &str) -> Option<u32> {
    date.get(..4)?.parse().ok()
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn stars(b: &Book) -> String {
    "★".repeat(b.rating.unwrap_or(0) as usize)
}

/// Reads the library CSV from a file or an http(s) URL.
fn load(src: &Option<String>, net: &dyn Net) -> Res<Vec<Book>> {
    let Some(p) = src else {
        return Err("no CSV: pass --csv <file or URL> or set GOODREADS_CSV".into());
    };
    let text = if is_url(p) { net.text(p)? } else { ctx(fs::read_to_string(p), p)? };
    let mut books = vec![];
    for r in csv::Reader::from_reader(strip_bom(&text).as_bytes()).into_deserialize::<Book>() {
        let mut b = ctx(r, p)?;
        b.isbn13 = clean_isbn(&b.isbn13);
        books.push(b);
    }
    Ok(books)
}

// -------------------------------------------------------------------- CLI

#[derive(Parser)]
#[command(name = "exlibris", version, about = "Your reading library as a CSV, with a static site and Open Library lookups")]
pub struct Cli {
    /// Library CSV: a file path or an http(s) URL
    #[arg(long, env = "GOODREADS_CSV", global = true)]
    csv: Option<String>,
    /// Leave it out to start an interactive session
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

// One line of an interactive session: a command without the program name.
#[derive(Parser)]
#[command(multicall = true, after_help = "Type `quit` or press Ctrl-D to leave.")]
struct Line {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List books from the CSV
    List {
        #[arg(long)]
        shelf: Option<String>,
        #[arg(long)]
        year: Option<u32>,
        #[arg(long)]
        rating: Option<u32>,
    },
    /// Find books in the CSV by title or author
    Find { query: String },
    /// Reading stats
    Stats {
        #[arg(long)]
        year: Option<u32>,
    },
    /// Generate a static, self-contained site (index.html)
    Site {
        #[arg(long, default_value = "site")]
        out: PathBuf,
        #[arg(long, default_value = "My Books")]
        title: String,
    },
    /// Add a book (ISBN or title) from Open Library to the local CSV
    Add {
        query: String,
        #[arg(long, default_value = "to-read", value_parser = clap::builder::PossibleValuesParser::new(["to-read", "currently-reading"]))]
        shelf: String,
    },
    /// Set a book's rating (0 clears it)
    Rate {
        query: String,
        #[arg(value_parser = clap::value_parser!(u32).range(0..=5))]
        stars: u32,
    },
    /// Mark a book as read
    Finish {
        query: String,
        #[arg(long, value_parser = clap::value_parser!(u32).range(0..=5))]
        rating: Option<u32>,
        /// Defaults to today (UTC)
        #[arg(long, value_parser = parse_date)]
        date: Option<String>,
    },
    /// List shelves with book counts
    Shelves,
    /// Move a book to another shelf
    Shelve {
        query: String,
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(["to-read", "currently-reading"]))]
        shelf: String,
    },
    /// Remove a book from a custom shelf (read/to-read/currently-reading: use `shelve` to move it)
    Unshelve {
        query: String,
        #[arg(value_parser = |s: &str| if SHELVES.contains(&s) { Err("main shelves are exclusive, use `shelve` to move the book".to_string()) } else { Ok(s.to_string()) })]
        shelf: String,
    },
    /// Delete a book from the CSV
    Rm { query: String },
    /// Search Open Library
    Search { query: String },
    /// Look up an ISBN on Open Library
    Isbn { isbn: String },
}

/// Parses `args`, runs the command (or a session if there is none), and returns the process exit code.
pub fn main_with(args: Vec<std::ffi::OsString>, net: &dyn Net, lines: Lines, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            return e.exit_code();
        }
    };
    let result = match cli.cmd {
        Some(cmd) => run(&cli.csv, cmd, net, out),
        None => repl(&cli.csv, net, lines, out, err),
    };
    match result {
        Ok(()) => 0,
        // `exlibris list | head` closes the pipe early; that's not an error.
        Err(e) if is_closed_pipe(&*e) => 0,
        Err(e) => {
            let _ = writeln!(err, "exlibris: {e}");
            1
        }
    }
}

fn is_closed_pipe(e: &(dyn Error + 'static)) -> bool {
    e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
}

/// Runs one command per line until `quit` or the end of input. A failed command doesn't end the session.
fn repl(csv: &Option<String>, net: &dyn Net, lines: Lines, out: &mut dyn Write, err: &mut dyn Write) -> Res<()> {
    let lib = csv.as_deref().unwrap_or("no library, restart with --csv <file>");
    writeln!(out, "exlibris {} ({lib})\nType `help` for commands, `quit` to leave.", env!("CARGO_PKG_VERSION"))?;
    while let Some(line) = lines()? {
        let words = match words(&line) {
            Ok(w) => w,
            Err(e) => {
                writeln!(err, "{e}")?;
                continue;
            }
        };
        match words.first().map(String::as_str) {
            None => continue,
            Some("quit" | "exit") => break,
            _ => {}
        }
        match Line::try_parse_from(words) {
            Err(e) => e.print()?,
            Ok(l) => match run(csv, l.cmd, net, out) {
                Err(e) if is_closed_pipe(&*e) => return Err(e),
                Err(e) => writeln!(err, "{e}")?,
                Ok(()) => {}
            },
        }
    }
    Ok(())
}

/// Splits a session line into arguments. Double quotes group words; an apostrophe is just a letter
/// (`find ender's game`). A query needs no quotes: `rate dune messiah 5` is `rate "dune messiah" 5`.
fn words(line: &str) -> Res<Vec<String>> {
    let mut words: Vec<String> = vec![];
    let mut word: Option<String> = None;
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            c if c.is_whitespace() && !quoted => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    if quoted {
        return Err("missing closing \"".into());
    }
    words.extend(word);
    // The query runs up to the first --option, less the final argument these three commands take.
    let end = words.iter().position(|w| w.starts_with("--")).unwrap_or(words.len());
    let has_final = matches!(words.first().map(String::as_str), Some("rate" | "shelve" | "unshelve"));
    let end = end - has_final as usize;
    if end > 2 {
        let query = words.drain(1..end).collect::<Vec<_>>().join(" ");
        words.insert(1, query);
    }
    Ok(words)
}

fn run(csv: &Option<String>, cmd: Cmd, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    match cmd {
        Cmd::List { shelf, year, rating } => list(csv, shelf, year, rating, net, out),
        Cmd::Find { query } => find(csv, &query, net, out),
        Cmd::Stats { year } => stats(csv, year, net, out),
        Cmd::Site { out: dir, title } => site(csv, &dir, &title, net, out),
        Cmd::Add { query, shelf } => add(csv, &query, &shelf, net, out),
        Cmd::Rate { query, stars } => rate(csv, &query, stars, out),
        Cmd::Finish { query, rating, date } => finish(csv, &query, rating, date, out),
        Cmd::Shelves => shelves(csv, net, out),
        Cmd::Shelve { query, shelf } => shelve(csv, &query, &shelf, out),
        Cmd::Unshelve { query, shelf } => unshelve(csv, &query, &shelf, out),
        Cmd::Rm { query } => rm(csv, &query, out),
        Cmd::Search { query } => search(csv, &query, net, out),
        Cmd::Isbn { isbn } => lookup(&isbn, net, out),
    }
}

// --------------------------------------------------------------- commands

fn print_books(out: &mut dyn Write, books: &[Book]) -> Res<()> {
    for b in books {
        writeln!(out, "{:<45.45} {:<24.24} {:<5} {}", b.title, b.author, stars(b), b.date_read)?;
    }
    writeln!(out, "{} books", books.len())?;
    Ok(())
}

fn list(csv: &Option<String>, shelf: Option<String>, year: Option<u32>, rating: Option<u32>, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let books: Vec<Book> = load(csv, net)?
        .into_iter()
        .filter(|b| shelf.as_deref().is_none_or(|s| b.on_shelf(s)))
        .filter(|b| year.is_none_or(|y| b.year() == Some(y)))
        .filter(|b| rating.is_none_or(|r| b.rating == Some(r)))
        .collect();
    print_books(out, &books)
}

fn shelves(csv: &Option<String>, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let books = load(csv, net)?;
    let mut names: Vec<String> = SHELVES.iter().map(|s| s.to_string()).collect();
    for b in &books {
        for s in b.shelves.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if !names.iter().any(|n| n == s) {
                names.push(s.to_string());
            }
        }
    }
    for n in names {
        writeln!(out, "{:>4}  {n}", books.iter().filter(|b| b.on_shelf(&n)).count())?;
    }
    Ok(())
}

fn find(csv: &Option<String>, query: &str, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let q = query.to_lowercase();
    let books: Vec<Book> = load(csv, net)?
        .into_iter()
        .filter(|b| b.title.to_lowercase().contains(&q) || b.author.to_lowercase().contains(&q))
        .collect();
    print_books(out, &books)
}

fn stats(csv: &Option<String>, year: Option<u32>, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let read: Vec<Book> = load(csv, net)?
        .into_iter()
        .filter(|b| b.shelf == "read")
        .filter(|b| year.is_none_or(|y| b.year() == Some(y)))
        .collect();
    let mut by_year: BTreeMap<String, (u32, u32)> = BTreeMap::new();
    let mut authors: BTreeMap<&str, u32> = BTreeMap::new();
    for b in &read {
        let key = b.year().map_or("undated".into(), |y| y.to_string());
        let e = by_year.entry(key).or_default();
        e.0 += 1;
        e.1 += b.pages.unwrap_or(0);
        *authors.entry(&b.author).or_default() += 1;
    }
    for (y, (n, p)) in &by_year {
        writeln!(out, "{y:<8} {n:>4} books {p:>7} pages")?;
    }
    let rated: Vec<u32> = read.iter().filter_map(|b| b.rating).filter(|&r| r > 0).collect();
    if !rated.is_empty() {
        let avg = rated.iter().sum::<u32>() as f64 / rated.len() as f64;
        writeln!(out, "avg rating {avg:.2} over {} rated books", rated.len())?;
    }
    let mut top: Vec<_> = authors.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    writeln!(out, "top authors:")?;
    for (a, n) in top.into_iter().take(5) {
        writeln!(out, "  {n:>3}  {a}")?;
    }
    Ok(())
}

fn render_site(title: &str, books: &[Book]) -> String {
    let mut html = format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>{t}</title>\
<style>body{{font:16px/1.4 system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem;color:#222}}\
.g{{display:grid;grid-template-columns:repeat(auto-fill,minmax(8rem,1fr));gap:1rem;padding:0;list-style:none}}\
img{{width:100%;aspect-ratio:2/3;object-fit:cover;background:#eee;border-radius:4px}}small{{color:#666;display:block}}\
@media(prefers-color-scheme:dark){{body{{background:#161616;color:#ddd}}small{{color:#999}}img{{background:#333}}}}</style>\
<h1>{t}</h1>",
        t = esc(title)
    );
    for (shelf, name) in [("currently-reading", "Currently reading"), ("read", "Read"), ("to-read", "To read")] {
        let mut on: Vec<&Book> = books.iter().filter(|b| b.shelf == shelf).collect();
        if on.is_empty() {
            continue;
        }
        on.sort_by(|a, b| b.date_read.cmp(&a.date_read)); // newest first
        html += &format!("<h2>{name} ({})</h2><ul class=g>", on.len());
        for b in on {
            let img = if b.isbn13.is_empty() {
                String::new()
            } else {
                format!("<img loading=lazy alt=\"\" src=\"https://covers.openlibrary.org/b/isbn/{}-M.jpg\">", esc(&b.isbn13))
            };
            html += &format!("<li>{img}<b>{}</b><small>{}</small><small>{}</small></li>", esc(&b.title), esc(&b.author), stars(b));
        }
        html += "</ul>";
    }
    html + "<p><small>Generated with exlibris. Covers from Open Library.</small>"
}

fn site(csv: &Option<String>, dir: &Path, title: &str, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let books = load(csv, net)?;
    ctx(fs::create_dir_all(dir), &dir.display().to_string())?;
    let f = dir.join("index.html");
    ctx(fs::write(&f, render_site(title, &books)), &f.display().to_string())?;
    writeln!(out, "wrote {} ({} books)", f.display(), books.len())?;
    Ok(())
}

fn add(csv: &Option<String>, query: &str, shelf: &str, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let path = local(csv)?;
    let mut t = Table::open(&path, true)?;
    let digits = clean_isbn(query);
    let is_isbn = matches!(digits.len(), 10 | 13) && digits.chars().all(|c| c.is_ascii_digit() || c == 'X' || c == 'x');
    let q = if is_isbn { format!("isbn:{digits}") } else { query.to_string() };
    let v = net.json(
        &format!("{OPEN_LIBRARY}/search.json"),
        &[("q", &q), ("limit", "1"), ("fields", "title,author_name,first_publish_year,number_of_pages_median,isbn,publisher")],
    )?;
    let Some(d) = v["docs"].get(0) else {
        return Err(format!("Open Library found nothing for \"{query}\"").into());
    };
    let title = d["title"].as_str().unwrap_or("?");
    let author = d["author_name"][0].as_str().unwrap_or("?");
    let isbn13 = if digits.len() == 13 && is_isbn {
        digits.clone()
    } else {
        let mut all = d["isbn"].as_array().into_iter().flatten().filter_map(|i| i.as_str());
        all.find(|i| i.len() == 13).unwrap_or("").to_string()
    };
    let dup = (0..t.rows.len()).any(|i| {
        (!isbn13.is_empty() && clean_isbn(t.get(i, "ISBN13")) == isbn13)
            || (t.get(i, "Title").eq_ignore_ascii_case(title) && t.get(i, "Author").eq_ignore_ascii_case(author))
    });
    if dup {
        return Err(format!("already in the library: {title} - {author}").into());
    }
    t.rows.push(vec![String::new(); t.headers.len()]);
    let i = t.rows.len() - 1;
    let n = |k: &str| d[k].as_f64().map_or(String::new(), |n| (n as u64).to_string());
    t.set(i, "Title", title);
    t.set(i, "Author", author);
    if !isbn13.is_empty() {
        t.set(i, "ISBN13", &format!("=\"{isbn13}\""));
    }
    t.set(i, "My Rating", "0");
    t.set(i, "Publisher", d["publisher"][0].as_str().unwrap_or(""));
    t.set(i, "Number of Pages", &n("number_of_pages_median"));
    t.set(i, "Year Published", &n("first_publish_year"));
    t.set(i, "Original Publication Year", &n("first_publish_year"));
    t.set(i, "Date Added", &today());
    t.set(i, "Exclusive Shelf", shelf);
    t.set(i, "Read Count", "0");
    t.save(&path)?;
    writeln!(out, "added to {shelf}: {title} - {author}")?;
    Ok(())
}

fn rate(csv: &Option<String>, query: &str, stars: u32, out: &mut dyn Write) -> Res<()> {
    let path = local(csv)?;
    let mut t = Table::open(&path, false)?;
    let i = t.pick(query)?;
    t.set(i, "My Rating", &stars.to_string());
    t.save(&path)?;
    writeln!(out, "{}: rated {stars}", t.get(i, "Title"))?;
    Ok(())
}

fn finish(csv: &Option<String>, query: &str, rating: Option<u32>, date: Option<String>, out: &mut dyn Write) -> Res<()> {
    let path = local(csv)?;
    let mut t = Table::open(&path, false)?;
    let i = t.pick(query)?;
    t.set(i, "Exclusive Shelf", "read");
    t.set(i, "Date Read", &date.unwrap_or_else(today));
    if let Some(r) = rating {
        t.set(i, "My Rating", &r.to_string());
    }
    if matches!(t.get(i, "Read Count"), "" | "0") {
        t.set(i, "Read Count", "1");
    }
    t.save(&path)?;
    writeln!(out, "{}: finished {}", t.get(i, "Title"), t.get(i, "Date Read"))?;
    Ok(())
}

fn shelve(csv: &Option<String>, query: &str, shelf: &str, out: &mut dyn Write) -> Res<()> {
    let path = local(csv)?;
    let mut t = Table::open(&path, false)?;
    let i = t.pick(query)?;
    t.set(i, "Exclusive Shelf", shelf);
    t.save(&path)?;
    writeln!(out, "{}: moved to {shelf}", t.get(i, "Title"))?;
    Ok(())
}

fn unshelve(csv: &Option<String>, query: &str, shelf: &str, out: &mut dyn Write) -> Res<()> {
    let path = local(csv)?;
    let mut t = Table::open(&path, false)?;
    let i = t.pick(query)?;
    let all = t.get(i, "Bookshelves").to_string();
    let kept: Vec<&str> = all.split(',').map(str::trim).filter(|x| !x.is_empty() && *x != shelf).collect();
    if kept.len() == all.split(',').map(str::trim).filter(|x| !x.is_empty()).count() {
        return Err(format!("{}: not on shelf {shelf}", t.get(i, "Title")).into());
    }
    t.set(i, "Bookshelves", &kept.join(", "));
    t.save(&path)?;
    writeln!(out, "{}: removed from {shelf}", t.get(i, "Title"))?;
    Ok(())
}

fn rm(csv: &Option<String>, query: &str, out: &mut dyn Write) -> Res<()> {
    let path = local(csv)?;
    let mut t = Table::open(&path, false)?;
    let i = t.pick(query)?;
    let title = t.get(i, "Title").to_string();
    t.rows.remove(i);
    t.save(&path)?;
    writeln!(out, "{title}: deleted")?;
    Ok(())
}

fn search(csv: &Option<String>, query: &str, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    // The CSV is optional here: without it nothing gets a check mark.
    let mine = if csv.is_some() { load(csv, net)? } else { vec![] };
    let v = net.json(
        &format!("{OPEN_LIBRARY}/search.json"),
        &[("q", query), ("limit", "10"), ("fields", "title,author_name,first_publish_year,isbn")],
    )?;
    for d in v["docs"].as_array().into_iter().flatten() {
        let title = d["title"].as_str().unwrap_or("?");
        let author = d["author_name"][0].as_str().unwrap_or("?");
        let year = d["first_publish_year"].as_u64().map_or("-".into(), |y| y.to_string());
        let isbns: Vec<&str> = d["isbn"].as_array().into_iter().flatten().filter_map(|i| i.as_str()).collect();
        let owned = mine.iter().any(|b| {
            isbns.contains(&b.isbn13.as_str()) || (b.title.eq_ignore_ascii_case(title) && b.author.eq_ignore_ascii_case(author))
        });
        writeln!(
            out,
            "{} {:<45.45} {:<24.24} {:<5} {}",
            if owned { "✓" } else { " " },
            title,
            author,
            year,
            isbns.first().unwrap_or(&"")
        )?;
    }
    Ok(())
}

fn lookup(isbn: &str, net: &dyn Net, out: &mut dyn Write) -> Res<()> {
    let v = net.json(&format!("{OPEN_LIBRARY}/isbn/{}.json", clean_isbn(isbn)), &[])?;
    writeln!(out, "title:     {}", v["title"].as_str().unwrap_or("?"))?;
    writeln!(out, "published: {}", v["publish_date"].as_str().unwrap_or("?"))?;
    writeln!(out, "pages:     {}", v["number_of_pages"].as_u64().map_or("?".into(), |n| n.to_string()))?;
    writeln!(out, "publisher: {}", v["publishers"][0].as_str().unwrap_or("?"))?;
    Ok(())
}
