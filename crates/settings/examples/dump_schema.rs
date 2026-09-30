//! Prints the settings JSON Schema to stdout (documentation asset /
//! CI validation aid): `cargo run -p settings --example dump_schema`.

fn main() {
    let schema = settings::json_schema();
    println!("{}", serde_json::to_string_pretty(&schema).unwrap());
}
