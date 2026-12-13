pub mod backend;
pub mod controller;
pub mod i18n;
pub mod model;
pub mod moonraker;
mod preview;
pub mod r528_system;
pub mod simulator;
mod toolpath;
pub mod visuals;

pub use backend::{PrinterBackend, SystemBackend};
pub use controller::{
    print_launch_banner, save_headless_png, AppController, HeadlessPlatform, LaunchOptions,
    SharedController,
};
pub use i18n::Strings;
pub use model::*;
pub use moonraker::MoonrakerBackend;
pub use preview::Preview;
pub use r528_system::{R528Paths, R528SystemBackend};
pub use visuals::{
    render_bed_mesh_heatmap, render_qr_code, render_radial_gauge,
    render_thermal_chart, render_thumbnail, VisualTheme,
};
