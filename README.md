<p align="center">
  <img src="assets/logo.svg" alt="exlibris logo" width="128" height="128">
</p>

<h1 align="center">exlibris</h1>

<p align="center">
  <img src="https://img.shields.io/badge/coverage-100%25-brightgreen" alt="100% test coverage (cargo tarpaulin)">
</p>

<p align="center">
  Your reading library as a plain CSV file, with an interactive prompt to edit it<br>
  and a one-file static site to share it.
</p>

Goodreads stopped issuing API keys in 2020, so there is no supported way to build on it. exlibris
doesn't try. Your library is a CSV file you own (start from your Goodreads export if you have one),
the book data comes from the free [Open Library](https://openlibrary.org) API, and the shelf you
share with other people is a static `index.html` you can host anywhere.

- **Your data stays yours.** One CSV file, no account, no login, no database.
- **Reads Goodreads exports as they are**, and keeps every column when it writes, so the file stays in the Goodreads format.
- **Edit at a prompt:** run `exlibris` and add books by ISBN or title, rate them, mark them finished, move them between shelves.
- **Publish a shelf:** generate a single self-contained HTML page with cover art, no JavaScript and automatic dark mode.
- **Works on a hosted CSV:** read commands accept a URL, so the file on your website is the source of truth.

## Install

You need a [Rust toolchain](https://rustup.rs).

```sh
git clone git@github.com:jaredforth/exlibris.git
cd exlibris
cargo install --path .
```

This puts an `exlibris` binary in `~/.cargo/bin`. If you'd rather type less, add
`alias gr=exlibris` to your shell config.

## Quick start

1. Export your library from Goodreads: **My Books → Import and export → Export Library**.
2. Point exlibris at the file, or set it once:

   ```sh
   export GOODREADS_CSV=~/books/goodreads_library_export.csv
   ```

3. Look around:

   ```text
   $ exlibris --csv books.csv
   exlibris 0.1.0 (books.csv)
   Type `help` for commands, `quit` to leave.
   exlibris> list --shelf read
   Dune                                          Frank Herbert            ★★★★★ 2023/04/09
   Children of Dune                              Frank Herbert            ★★★★  2024/02/11
   The Martian                                   Andy Weir                ★★★★  2022/08/30
   3 books

   exlibris> stats
   2022        1 books     369 pages
   2023        1 books     604 pages
   2024        1 books     444 pages
   avg rating 4.33 over 3 rated books
   top authors:
       2  Frank Herbert
       1  Andy Weir
   ```

No Goodreads export? Run `exlibris --csv books.csv` and `add <isbn or title>`: it creates the file for you.

## Commands

`exlibris` with no command starts a session on the library given by `--csv <file or URL>` (or
`GOODREADS_CSV`). Type one command per line; `help` lists them, the up arrow recalls earlier lines,
and `quit` or Ctrl-D leaves. Every change is saved as soon as the command finishes. Titles need no
quotes: `rate dune messiah 5` works. Quote option values with spaces: `list --shelf "my shelf"`.

For scripts, put a command after `exlibris` to run just that one and exit:
`exlibris --csv books.csv rate "dune messiah" 5`. Here your shell splits the words, so quote titles.

| Command | What it does |
|---|---|
| `list [--shelf S] [--year Y] [--rating N]` | List books. Shelves are `read`, `to-read`, `currently-reading`, or any custom shelf. |
| `shelves` | List every shelf with its book count. |
| `find <query>` | Search your library by title or author, ignoring case. |
| `stats [--year Y]` | Books and pages per year, average rating, top authors. |
| `site [--out DIR] [--title T]` | Write a static page to `DIR/index.html` (default `site/`). |
| `add <isbn or title> [--shelf to-read\|currently-reading]` | Look the book up on Open Library and add it to your CSV. |
| `rate <query> <0-5>` | Set a rating. `0` clears it. |
| `finish <query> [--rating N] [--date YYYY/MM/DD]` | Mark a book read. The date defaults to today (UTC). |
| `shelve <query> <to-read\|currently-reading>` | Move a book to another shelf. |
| `unshelve <query> <shelf>` | Take a book off a custom shelf. |
| `rm <query>` | Delete a book from your CSV. |
| `search <query>` | Search Open Library. Books already in your library get a ✓. |
| `isbn <isbn>` | Show a book's details from Open Library. |

**Write commands** (`add`, `rate`, `finish`, `shelve`, `unshelve`, `rm`) need a local file. They refuse a URL
because they can't write to your website; edit the local copy, then upload it. Their `<query>`
matches a title, an author or an ISBN, and must match exactly one book. If it matches several,
exlibris lists them and changes nothing, so be more specific. An exact title wins over a longer one
(`dune` picks *Dune*, not *Dune Messiah*).

**Safe writes.** Each write goes to a temporary file first and is then renamed over your CSV, so a
failed write can't truncate your library. All other columns are left exactly as they were.

**`add` uses the top Open Library result.** Title and author are what matter. Publisher, page
count and year come from the work, not necessarily the edition you own, so fix them by hand if you
care.

## Publish a static page

```sh
exlibris --csv https://example.com/books.csv site --out public --title "My Books"
```

The result is one self-contained `index.html`: three sections (Currently reading, Read, To read),
a cover grid with title, author and stars, and light and dark themes. Covers load from Open
Library by ISBN, so books without an ISBN show text only. Anyone can host it, because it's a
single static file. Re-run the command whenever your CSV changes, by hand or from a cron job or CI.

## CSV format

exlibris reads the Goodreads export format. It needs these columns and refuses a file without
them:

`Title`, `Author`, `ISBN13`, `My Rating`, `Number of Pages`, `Date Read`, `Exclusive Shelf`, `Bookshelves`

It copes with Goodreads quirks: ratings written as `4.0`, ISBNs written as `="9780441172719"`, a
byte-order mark at the start of the file, and blank numbers and dates. Columns it doesn't know
(reviews, notes, publisher and so on) are preserved when it saves. When it adds a book it fills
the columns that exist and leaves the rest empty.

## Development

```sh
cargo test
```

Tests cover every line and function of the library without touching the network: Open Library is
replaced by a fake, and the real HTTP client is tested against a local server. To check coverage
(`cargo install cargo-llvm-cov`; with a non-rustup Rust, set `LLVM_COV` and `LLVM_PROFDATA` to
LLVM 21's tools):

```sh
cargo llvm-cov --ignore-filename-regex '(main|tests)\.rs' --fail-under-lines 100
```

All the logic lives in `src/lib.rs`, so it can be tested. `src/main.rs` is a small wrapper
that connects the real network, stdout and line editor, which is why the report leaves it out. The few regions
the tests can't reach are error branches for failures that unit tests can't cause, such as a full
disk while writing.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <http://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <http://opensource.org/licenses/MIT>)

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

## Credits

Book data and covers come from [Open Library](https://openlibrary.org), a project of the Internet
Archive. The logo is an original bookplate drawing, in `assets/logo.svg`.
