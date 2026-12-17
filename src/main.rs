use clap::{Parser, Subcommand};
use serde::Deserialize;
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}, process::exit, time::{SystemTime, UNIX_EPOCH}};

#[derive(Deserialize, Clone)]
struct Book {
    #[serde(rename = "Title")]
    title: String,
    #[serde(rename = "Author")]
    author: String,
    #[serde(rename = "ISBN13")]
    isbn13: String,
    #[serde(rename = "My Rating")]
    rating: Option<u32>,
    #[serde(rename = "Number of Pages")]
    pages: Option<u32>,
    #[serde(rename = "Date Read")]
    date_read: String,
    #[serde(rename = "Exclusive Shelf")]
    shelf: String,
    #[serde(rename = "Bookshelves")]
    shelves: String,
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

const SHELVES: [&str; 3] = ["to-read", "currently-reading", "read"];
const DEFAULT_HEADER: &str = "Book Id,Title,Author,ISBN13,My Rating,Publisher,Number of Pages,Year Published,Date Read,Date Added,Bookshelves,Exclusive Shelf,Read Count";
const REQUIRED: [&str; 8] = ["Title", "Author", "ISBN13", "My Rating", "Number of Pages", "Date Read", "Exclusive Shelf", "Bookshelves"];

/// The CSV as raw cells, so writes keep every column Goodreads put there.
struct Table {
    headers: Vec<String>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn open(path: &Path, create: bool) -> Table {
        let text = match fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if create && e.kind() == std::io::ErrorKind::NotFound => format!("{DEFAULT_HEADER}\n"),
            Err(e) => die(&format!("{}: {e}", path.display())),
        };
        let mut rd = csv::Reader::from_reader(text.trim_start_matches('\u{feff}').as_bytes());
        let headers: Vec<String> = rd.headers().unwrap_or_else(|e| die(&e.to_string())).iter().map(String::from).collect();
        if let Some(m) = REQUIRED.iter().find(|r| !headers.iter().any(|h| h == *r)) {
            die(&format!("{}: missing column {m}", path.display()));
        }
        let rows = rd
            .records()
            .map(|r| r.unwrap_or_else(|e| die(&format!("bad CSV row: {e}"))).iter().map(String::from).collect())
            .collect();
        Table { headers, rows }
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
    fn save(&self, path: &Path) {
        let tmp = path.with_extension("csv.tmp");
        let res = (|| -> Result<(), Box<dyn std::error::Error>> {
            let mut w = csv::Writer::from_path(&tmp)?;
            w.write_record(&self.headers)?;
            for r in &self.rows {
                w.write_record(r)?;
            }
            w.flush()?;
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        res.unwrap_or_else(|e| die(&format!("{}: {e}", path.display())));
    }

    /// The one row matching `q` (title, author or ISBN); dies if none or ambiguous.
    fn pick(&self, q: &str) -> usize {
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
            [i] => *i,
            [] => die(&format!("no book matches \"{q}\"")),
            _ => {
                let exact: Vec<usize> = hits.iter().copied().filter(|&i| self.get(i, "Title").to_lowercase() == q).collect();
                if let [i] = exact.as_slice() {
                    return *i;
                }
                let list: Vec<String> =
                    hits.iter().take(10).map(|&i| format!("  {} - {}", self.get(i, "Title"), self.get(i, "Author"))).collect();
                die(&format!("\"{q}\" matches {} books, be more specific:\n{}", hits.len(), list.join("\n")))
            }
        }
    }
}

fn local(src: &Option<String>) -> PathBuf {
    match src {
        Some(p) if !p.starts_with("http://") && !p.starts_with("https://") => PathBuf::from(p),
        Some(_) => die("write commands need a local CSV file, not a URL: edit it locally, then upload it"),
        None => die("no CSV: pass --csv <file> or set GOODREADS_CSV"),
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

#[derive(Parser)]
#[command(name = "exlibris", about = "Goodreads CSV export + Open Library")]
struct Cli {
    /// Library CSV: a file path or an http(s) URL
    #[arg(long, env = "GOODREADS_CSV", global = true)]
    csv: Option<String>,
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
    /// Move a book to another shelf
    Shelve {
        query: String,
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(["to-read", "currently-reading"]))]
        shelf: String,
    },
    /// Search Open Library
    Search { query: String },
    /// Look up an ISBN on Open Library
    Isbn { isbn: String },
}

fn load(src: &Option<String>) -> Vec<Book> {
    let Some(p) = src else {
        die("no CSV: pass --csv <file or URL> or set GOODREADS_CSV");
    };
    let text = if p.starts_with("http://") || p.starts_with("https://") {
        http().get(p).send().and_then(|r| r.error_for_status()).and_then(|r| r.text()).map_err(|e| e.to_string())
    } else {
        fs::read_to_string(p).map_err(|e| e.to_string())
    }
    .unwrap_or_else(|e| die(&format!("{p}: {e}")));
    csv::Reader::from_reader(text.trim_start_matches('\u{feff}').as_bytes())
        .into_deserialize()
        .map(|r: Result<Book, _>| {
            let mut b = r.unwrap_or_else(|e| die(&format!("bad CSV row: {e}")));
            b.isbn13 = clean_isbn(&b.isbn13);
            b
        })
        .collect()
}

fn die(msg: &str) -> ! {
    eprintln!("exlibris: {msg}");
    exit(1)
}

fn print_books(books: &[Book]) {
    for b in books {
        let stars = "★".repeat(b.rating.unwrap_or(0) as usize);
        println!("{:<45.45} {:<24.24} {:<5} {}", b.title, b.author, stars, b.date_read);
    }
    println!("{} books", books.len());
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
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
            let stars = "★".repeat(b.rating.unwrap_or(0) as usize);
            html += &format!("<li>{img}<b>{}</b><small>{}</small><small>{stars}</small>", esc(&b.title), esc(&b.author));
            html += "</li>";
        }
        html += "</ul>";
    }
    html + "<p><small>Generated with exlibris. Covers from Open Library.</small>"
}

fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .user_agent("exlibris")
        .build()
        .unwrap_or_else(|e| die(&e.to_string()))
}

fn get_json(url: &str, params: &[(&str, &str)]) -> serde_json::Value {
    http()
        .get(url)
        .query(params)
        .send()
        .and_then(|r| r.error_for_status())
        .and_then(|r| r.json())
        .unwrap_or_else(|e| die(&format!("Open Library request failed: {e}")))
}

fn main() {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::List { shelf, year, rating } => {
            let books: Vec<Book> = load(&cli.csv)
                .into_iter()
                .filter(|b| shelf.as_deref().is_none_or(|s| b.on_shelf(s)))
                .filter(|b| year.is_none_or(|y| b.year() == Some(y)))
                .filter(|b| rating.is_none_or(|r| b.rating == Some(r)))
                .collect();
            print_books(&books);
        }
        Cmd::Site { out, title } => {
            let books = load(&cli.csv);
            fs::create_dir_all(&out).unwrap_or_else(|e| die(&format!("{}: {e}", out.display())));
            let f = out.join("index.html");
            fs::write(&f, render_site(&title, &books)).unwrap_or_else(|e| die(&format!("{}: {e}", f.display())));
            println!("wrote {} ({} books)", f.display(), books.len());
        }
        Cmd::Add { query, shelf } => {
            let path = local(&cli.csv);
            let mut t = Table::open(&path, true);
            let digits = clean_isbn(&query);
            let is_isbn = matches!(digits.len(), 10 | 13) && digits.chars().all(|c| c.is_ascii_digit() || c == 'X' || c == 'x');
            let q = if is_isbn { format!("isbn:{digits}") } else { query.clone() };
            let v = get_json(
                "https://openlibrary.org/search.json",
                &[("q", &q), ("limit", "1"), ("fields", "title,author_name,first_publish_year,number_of_pages_median,isbn,publisher")],
            );
            let Some(d) = v["docs"].get(0) else { die(&format!("Open Library found nothing for \"{query}\"")) };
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
                die(&format!("already in the library: {title} - {author}"));
            }
            t.rows.push(vec![String::new(); t.headers.len()]);
            let i = t.rows.len() - 1;
            let num = |k: &str| d[k].as_f64().map_or(String::new(), |n| (n as u64).to_string());
            t.set(i, "Title", title);
            t.set(i, "Author", author);
            if !isbn13.is_empty() {
                t.set(i, "ISBN13", &format!("=\"{isbn13}\""));
            }
            t.set(i, "My Rating", "0");
            t.set(i, "Publisher", d["publisher"][0].as_str().unwrap_or(""));
            t.set(i, "Number of Pages", &num("number_of_pages_median"));
            t.set(i, "Year Published", &num("first_publish_year"));
            t.set(i, "Original Publication Year", &num("first_publish_year"));
            t.set(i, "Date Added", &today());
            t.set(i, "Exclusive Shelf", &shelf);
            t.set(i, "Read Count", "0");
            t.save(&path);
            println!("added to {shelf}: {title} - {author}");
        }
        Cmd::Rate { query, stars } => {
            let path = local(&cli.csv);
            let mut t = Table::open(&path, false);
            let i = t.pick(&query);
            t.set(i, "My Rating", &stars.to_string());
            t.save(&path);
            println!("{}: rated {stars}", t.get(i, "Title"));
        }
        Cmd::Finish { query, rating, date } => {
            let path = local(&cli.csv);
            let mut t = Table::open(&path, false);
            let i = t.pick(&query);
            t.set(i, "Exclusive Shelf", "read");
            t.set(i, "Date Read", &date.unwrap_or_else(today));
            if let Some(r) = rating {
                t.set(i, "My Rating", &r.to_string());
            }
            if matches!(t.get(i, "Read Count"), "" | "0") {
                t.set(i, "Read Count", "1");
            }
            t.save(&path);
            println!("{}: finished {}", t.get(i, "Title"), t.get(i, "Date Read"));
        }
        Cmd::Shelve { query, shelf } => {
            let path = local(&cli.csv);
            let mut t = Table::open(&path, false);
            let i = t.pick(&query);
            t.set(i, "Exclusive Shelf", &shelf);
            t.save(&path);
            println!("{}: moved to {shelf}", t.get(i, "Title"));
        }
        Cmd::Find { query } => {
            let q = query.to_lowercase();
            let books: Vec<Book> = load(&cli.csv)
                .into_iter()
                .filter(|b| b.title.to_lowercase().contains(&q) || b.author.to_lowercase().contains(&q))
                .collect();
            print_books(&books);
        }
        Cmd::Stats { year } => {
            let read: Vec<Book> = load(&cli.csv)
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
                println!("{y:<8} {n:>4} books {p:>7} pages");
            }
            let rated: Vec<u32> = read.iter().filter_map(|b| b.rating).filter(|&r| r > 0).collect();
            if !rated.is_empty() {
                let avg = rated.iter().sum::<u32>() as f64 / rated.len() as f64;
                println!("avg rating {avg:.2} over {} rated books", rated.len());
            }
            let mut top: Vec<_> = authors.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
            println!("top authors:");
            for (a, n) in top.into_iter().take(5) {
                println!("  {n:>3}  {a}");
            }
        }
        Cmd::Search { query } => {
            // The CSV is optional here: without it nothing gets a check mark.
            let mine = if cli.csv.is_some() { load(&cli.csv) } else { vec![] };
            let v = get_json(
                "https://openlibrary.org/search.json",
                &[("q", &query), ("limit", "10"), ("fields", "title,author_name,first_publish_year,isbn")],
            );
            for d in v["docs"].as_array().into_iter().flatten() {
                let title = d["title"].as_str().unwrap_or("?");
                let author = d["author_name"][0].as_str().unwrap_or("?");
                let year = d["first_publish_year"].as_u64().map_or("-".into(), |y| y.to_string());
                let isbns: Vec<&str> = d["isbn"].as_array().into_iter().flatten().filter_map(|i| i.as_str()).collect();
                let owned = mine.iter().any(|b| {
                    isbns.contains(&b.isbn13.as_str())
                        || (b.title.eq_ignore_ascii_case(title) && b.author.eq_ignore_ascii_case(author))
                });
                println!(
                    "{} {:<45.45} {:<24.24} {:<5} {}",
                    if owned { "✓" } else { " " },
                    title,
                    author,
                    year,
                    isbns.first().unwrap_or(&"")
                );
            }
        }
        Cmd::Isbn { isbn } => {
            let isbn = clean_isbn(&isbn);
            let v = get_json(&format!("https://openlibrary.org/isbn/{isbn}.json"), &[]);
            println!("title:     {}", v["title"].as_str().unwrap_or("?"));
            println!("published: {}", v["publish_date"].as_str().unwrap_or("?"));
            println!("pages:     {}", v["number_of_pages"].as_u64().map_or("?".into(), |n| n.to_string()));
            println!("publisher: {}", v["publishers"][0].as_str().unwrap_or("?"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_unique_exact_and_isbn() {
        let row = |t: &str, a: &str, i: &str| vec![t.to_string(), a.to_string(), i.to_string()];
        let t = Table {
            headers: vec!["Title".into(), "Author".into(), "ISBN13".into()],
            rows: vec![row("Dune", "Frank Herbert", "=\"9780441172719\""), row("Dune Messiah", "Frank Herbert", ""), row("The Martian", "Andy Weir", "")],
        };
        assert_eq!(t.pick("martian"), 2);
        assert_eq!(t.pick("dune"), 0); // exact title beats the longer match
        assert_eq!(t.pick("9780441172719"), 0);
    }

    #[test]
    fn isbn_and_year() {
        assert_eq!(clean_isbn("=\"9780441172719\""), "9780441172719");
        assert_eq!(clean_isbn("=\"\""), "");
        assert_eq!(year_of("2023/04/09"), Some(2023));
        assert_eq!(year_of(""), None);
        assert_eq!(year_of("abc"), None);
        assert_eq!(ymd(0), "1970/01/01");
        assert_eq!(ymd(19723), "2024/01/01");
        assert_eq!(ymd(19782), "2024/02/29");
        assert!(parse_date("2024/02/29").is_ok() && parse_date("2024-02-29").is_err());
        assert_eq!(esc("<b a=\"1\">&"), "&lt;b a=&quot;1&quot;&gt;&amp;");
    }
}
