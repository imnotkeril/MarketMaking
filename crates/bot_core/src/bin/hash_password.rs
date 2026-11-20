//! Generates an argon2 PHC hash for `AUTH_PASSWORD_HASH` (.env):
//!
//! ```text
//! cargo run --bin hash_password -- <plaintext>
//! ```

use argon2::password_hash::{rand_core::OsRng, SaltString};
use argon2::{Argon2, PasswordHasher};

fn main() {
    let Some(password) = std::env::args().nth(1) else {
        eprintln!("usage: hash_password <plaintext>");
        std::process::exit(2);
    };
    let salt = SaltString::generate(&mut OsRng);
    match Argon2::default().hash_password(password.as_bytes(), &salt) {
        Ok(hash) => println!("{hash}"),
        Err(err) => {
            eprintln!("hashing failed: {err}");
            std::process::exit(1);
        }
    }
}
