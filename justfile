run:
    cargo run

build:
    cargo build

test:
    cargo test

fmt:
    cargo fmt

check: build test fmt
    cargo check
    cargo clippy
    cargo audit
    cargo machete
    cargo outdated
