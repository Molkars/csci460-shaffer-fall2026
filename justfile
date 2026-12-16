default:
    @just --list

# Rust
build:
    cargo build

# user programs, linked at 0x40000000 with the syscall library
user NAME:
  mkdir -p target/os
  cargo run -q -p oakc -- os/{{NAME}}.oak --import os/user.oak --emit bin --base 0x40000000 -o target/os/{{NAME}}.bin

# assemble the os (kernel + gol) to a flat image: os/os.bin
os-bin: (user "gol")
  cargo run -q -p oakc -- --emit bin -o os/os.bin ./os/os.oak --import os/boot.oak --embed GOL=target/os/gol.bin

emit:
  cargo run -q -p oakc -- os/gol.oak --import os/user.oak --emit asm
  cargo run -q -p oakc -- --emit asm ./os/os.oak --import os/nil.oak

# run the image (1 MiB of RAM; `--mem KiB` to change); stdin is the keyboard, the console goes to stderr (the
# instruction trace on stdout is dropped)
run: os-bin
  cargo run -q -p ash-emulator > /dev/null

test:
    cargo nextest run

check:
    cargo clippy --all-targets -- -D warnings
    cargo fmt --check

fmt:
    cargo fmt

# Python (uv)
sync:
    uv sync

py *args:
    uv run {{args}}
