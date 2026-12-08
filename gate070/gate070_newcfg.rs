// The app's new-recording config in this tree: ProjectConfiguration::for_new_project() plus the
// built-in Default preset (apps/desktop-gpui/src/presets.rs default_project_config).
fn main() {
    let mut c = cap_project::ProjectConfiguration::for_new_project();
    if c.background.padding <= f64::EPSILON {
        c.background.padding = 10.0;
    }
    if c.background.rounding <= f64::EPSILON {
        c.background.rounding = match c.background.padding_mode {
            cap_project::PaddingMode::Even => cap_project::NEW_PROJECT_ROUNDING,
            cap_project::PaddingMode::Proportional => 7.5,
        };
    }
    println!("{}", serde_json::to_string_pretty(&c).unwrap());
}
