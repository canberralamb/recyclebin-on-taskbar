//! Offline public-symbol dump for the locally cached Taskbar.View PDB.
//! Usage: f3-pdbtool <pdb> <output.tsv>

use pdb::FallibleIterator;
use std::io::{BufWriter, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: f3-pdbtool <pdb> <output.tsv>");
        std::process::exit(2);
    }
    let file = std::fs::File::open(&args[1])?;
    let mut pdb = pdb::PDB::open(file)?;
    let address_map = pdb.address_map()?;
    let mut out = BufWriter::new(std::fs::File::create(&args[2])?);
    let symbols = pdb.global_symbols()?;
    let mut iter = symbols.iter();
    let mut count = 0usize;
    while let Some(sym) = iter.next()? {
        if let Ok(pdb::SymbolData::Public(p)) = sym.parse() {
            if let Some(rva) = p.offset.to_rva(&address_map) {
                writeln!(out, "{:#x}\t{}", rva.0, p.name)?;
                count += 1;
            }
        }
    }
    out.flush()?;
    eprintln!("wrote {count} public symbols");
    Ok(())
}
