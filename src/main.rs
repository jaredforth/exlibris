use rustyline::{error::ReadlineError, DefaultEditor};

fn main() {
    let mut editor = None;
    let mut lines = || {
        if editor.is_none() {
            editor = Some(DefaultEditor::new()?);
        }
        let ed = editor.as_mut().unwrap();
        match ed.readline("exlibris> ") {
            Ok(line) => {
                ed.add_history_entry(&line)?;
                Ok(Some(line))
            }
            Err(ReadlineError::Interrupted) => Ok(Some(String::new())), // Ctrl-C drops the line, not the session
            Err(ReadlineError::Eof) => Ok(None),
            Err(e) => Err(e.into()),
        }
    };
    let code = exlibris::main_with(std::env::args_os().collect(), &exlibris::Web, &mut lines, &mut std::io::stdout().lock(), &mut std::io::stderr());
    std::process::exit(code);
}
