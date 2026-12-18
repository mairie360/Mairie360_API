//! `mairie360-api document-check`: checks a bundle of document templates exactly as this API
//! checks it before serving it (MAIR-1273). A subcommand of the API binary, not a second binary:
//! Typst is linked once in the image. The CI of `mairie360/Templates` runs it from the image of
//! each environment, so it checks with the very Typst version and data contracts of that API:
//!
//! ```text
//! mairie360-api document-check <bundle directory | bundle.tar.gz> [--out <directory>]
//! ```
//!
//! For every template: `example.json` follows `schema.json`, the data this API sends for the
//! document follows it too, and both compile. Every document of the API must have a template.
//! With `--out`, writes `<document>.example.pdf` and `<document>.api.pdf` for a visual check.
//! Exits 0 when the bundle is clean, 1 when it is not, 2 on a usage or reading error.

use std::path::{Path, PathBuf};

use documents::{Bundle, DocumentEngine};

fn usage() -> u8 {
    eprintln!("usage: mairie360-api document-check <bundle directory | bundle.tar.gz> [--out <directory>]");
    2
}

/// Runs the check on `args` (what follows `document-check`); the exit code of the process.
pub fn run(args: &[String]) -> u8 {
    let (input, out) = match args {
        [input] => (PathBuf::from(input), None),
        [input, flag, out] if flag == "--out" => (PathBuf::from(input), Some(PathBuf::from(out))),
        _ => return usage(),
    };
    let bundle = match read(&input) {
        Ok(bundle) => bundle,
        Err(error) => {
            eprintln!("{}: {error}", input.display());
            return 2;
        }
    };
    println!(
        "bundle {} (commit {}), Typst {}",
        bundle.version(),
        bundle.commit().unwrap_or("-"),
        documents::TYPST_VERSION
    );
    let contracts = crate::documents::contracts();
    let engine = DocumentEngine::embedded(&contracts);
    let report = engine.apply(&bundle);
    for document in &report.loaded {
        println!("ok       {document}");
    }
    for (document, reason) in &report.refused {
        println!("REFUSED  {document}: {reason}");
    }
    for document in &report.missing {
        println!(
            "MISSING  {document}: the API renders this document, the bundle has no template for it"
        );
    }
    if let Some(out) = out {
        if let Err(error) = write_previews(&engine, &report.loaded, &contracts, &out) {
            eprintln!("{}: {error}", out.display());
            return 2;
        }
    }
    if report.is_clean() {
        0
    } else {
        1
    }
}

fn read(input: &Path) -> Result<Bundle, Box<dyn std::error::Error>> {
    if input.is_dir() {
        Ok(Bundle::from_dir(input)?)
    } else {
        Ok(Bundle::from_tar_gz(&std::fs::read(input)?)?)
    }
}

fn write_previews(
    engine: &DocumentEngine,
    loaded: &[String],
    contracts: &[documents::Contract],
    out: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(out)?;
    for document in loaded {
        let Some(template) = engine.template(document) else {
            continue;
        };
        std::fs::write(
            out.join(format!("{document}.example.pdf")),
            engine.render(document, template.example())?,
        )?;
        for contract in contracts.iter().filter(|c| c.document == document) {
            std::fs::write(
                out.join(format!("{document}.api.pdf")),
                engine.render(document, &(contract.sample)())?,
            )?;
        }
        println!("preview  {document} -> {}", out.display());
    }
    Ok(())
}
