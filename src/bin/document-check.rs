//! `document-check`: checks a bundle of document templates exactly as this API checks it before
//! serving it (MAIR-1273). Shipped in the image next to the API (`/app/document-check`), so the
//! CI of `mairie360/Templates` checks with the very Typst version and data contracts of the API
//! of each environment:
//!
//! ```text
//! document-check <bundle directory | bundle.tar.gz> [--out <directory>]
//! ```
//!
//! For every template: `example.json` follows `schema.json`, the data this API sends for the
//! document follows it too, and both compile. Every document of the API must have a template.
//! With `--out`, writes `<document>.example.pdf` and `<document>.api.pdf` for a visual check.
//! Exits 0 when the bundle is clean, 1 when it is not, 2 on a usage or reading error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use documents::{Bundle, DocumentEngine};

fn usage() -> ExitCode {
    eprintln!("usage: document-check <bundle directory | bundle.tar.gz> [--out <directory>]");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (input, out) = match args.as_slice() {
        [input] => (PathBuf::from(input), None),
        [input, flag, out] if flag == "--out" => (PathBuf::from(input), Some(PathBuf::from(out))),
        _ => return usage(),
    };
    let bundle = match read(&input) {
        Ok(bundle) => bundle,
        Err(error) => {
            eprintln!("{}: {error}", input.display());
            return ExitCode::from(2);
        }
    };
    println!(
        "bundle {} (commit {}), Typst {}",
        bundle.version(),
        bundle.commit().unwrap_or("-"),
        documents::TYPST_VERSION
    );
    let contracts = mairie360_api::documents::contracts();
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
            return ExitCode::from(2);
        }
    }
    if report.is_clean() {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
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
