# hq

A Mac system monitor with a small kanban board, in Rust and egui. Building for as a centralised, lightweight HQ for my personal/work projects.

    cargo run --release              # open the window
    cargo run --release -- --probe   # print every data source once, in the terminal
    cargo test                       # unit tests, plus the whole window driven without a screen

Cards and profiles are saved in `~/Library/Application Support/hq/hq.sqlite3`.
Set `HQ_DB` to use another file.

Click a card to edit its text and tags. The tags above the board filter it: picking several
shows cards with any of them.
