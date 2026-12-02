//! Build-host tool. Receives an Ed25519 PKCS#8 DER key on stdin and writes
//! only the detached signature and public verification key to the package.
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{fs, io::Read, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [directory] = args.as_slice() else {
        return Err("expected a staging directory".into());
    };
    let directory = PathBuf::from(directory);
    let mut bytes = Vec::new();
    std::io::stdin().take(257).read_to_end(&mut bytes)?;
    if bytes.len() > 256 {
        return Err("unexpected key length".into());
    }
    let signer =
        Ed25519KeyPair::from_pkcs8_maybe_unchecked(&bytes).map_err(|_| "invalid Ed25519 key")?;
    let header = fs::read(directory.join("tip-engine.json"))?;
    fs::write(
        directory.join("tip-engine.sig"),
        signer.sign(&header).as_ref(),
    )?;
    fs::write(
        directory.join("tip-engine.pub"),
        signer.public_key().as_ref(),
    )?;
    Ok(())
}
