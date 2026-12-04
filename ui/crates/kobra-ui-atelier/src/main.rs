use kobra_ui_core::LaunchOptions;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let opts = LaunchOptions::parse_args();
    kobra_ui_atelier::run(opts)
}
