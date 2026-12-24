//! `cargo run --example render -- in.html out.pdf font.ttf [more fonts...]`
//!
//! Images load from paths relative to the HTML file. `PDF_PASSWORD=secret`
//! in the environment encrypts the output with that user password; `PDF_A=1`
//! writes PDF/A; `PDF_TAGGED=1` a tagged PDF.
use html_pdf::{Encryption, Font, Options, render};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output, fonts @ ..] = args.as_slice() else {
        return Err("usage: render <in.html> <out.pdf> <font.ttf>...".into());
    };
    let data: Vec<Vec<u8>> = fonts.iter().map(std::fs::read).collect::<Result<_, _>>()?;
    let fonts = data
        .iter()
        .map(|d| Font::new(d))
        .collect::<Result<_, _>>()?;
    let html = std::fs::read_to_string(input)?;
    let dir = std::path::Path::new(input)
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_owned();
    let mut opts = Options::new(fonts);
    opts.resources = Some(Box::new(move |src| std::fs::read(dir.join(src)).ok()));
    opts.pdfa = std::env::var_os("PDF_A").is_some();
    opts.tagged = std::env::var_os("PDF_TAGGED").is_some();
    if let Ok(password) = std::env::var("PDF_PASSWORD") {
        opts.encryption = Some(Encryption {
            user_password: password,
            owner_password: "owner".into(),
            allow_print: true,
            ..Encryption::default()
        });
    }
    std::fs::write(output, render(&html, &opts)?)?;
    Ok(())
}
