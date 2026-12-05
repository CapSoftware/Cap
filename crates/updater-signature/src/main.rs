//! `cap-updater-mldsa keygen`: print a new private key (base64 PKCS#8) and its
//! public key (base64 DER).
//! `cap-updater-mldsa sign <artifact> <minisign .sig> <out dir>`: sign with the
//! key in `CAP_UPDATER_MLDSA_KEY` and write `<out dir>/<address>.mldsa.sig`.
//! `cap-updater-mldsa verify <artifact> <signature file> <public key>`.

use std::{io::Read as _, path::Path, process::ExitCode};

use cap_updater_signature::{ArtifactDigest, Digest, SigningKey, signature_file_name, verify};

fn digest_file(path: &Path) -> Result<ArtifactDigest, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut digest = Digest::default();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            return Ok(digest.finish());
        }
        digest.update(&buffer[..read]);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    match args {
        [command] if command == "keygen" => {
            let (private, public) = SigningKey::generate().map_err(|error| error.to_string())?;
            println!("private {private}");
            println!("public {public}");
            Ok(())
        }
        [command, artifact, minisign, out] if command == "sign" => {
            let key = std::env::var("CAP_UPDATER_MLDSA_KEY")
                .map_err(|_| "CAP_UPDATER_MLDSA_KEY is not set".to_string())?;
            let key = SigningKey::from_base64(&key).map_err(|error| error.to_string())?;
            let minisign = std::fs::read_to_string(minisign).map_err(|error| error.to_string())?;
            let signature = key
                .sign(&digest_file(Path::new(artifact))?)
                .map_err(|error| error.to_string())?;
            let path = Path::new(out).join(signature_file_name(&minisign));
            std::fs::write(&path, signature).map_err(|error| error.to_string())?;
            println!("{}", path.display());
            Ok(())
        }
        [command, artifact, signature, public_key] if command == "verify" => {
            let signature = std::fs::read(signature).map_err(|error| error.to_string())?;
            verify(public_key, &signature, &digest_file(Path::new(artifact))?)
                .map_err(|error| error.to_string())?;
            println!("ok");
            Ok(())
        }
        _ => Err("usage: cap-updater-mldsa keygen | sign <artifact> <minisign sig> <out dir> | verify <artifact> <signature file> <public key>".to_string()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
