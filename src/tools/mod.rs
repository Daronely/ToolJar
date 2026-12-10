//! Tool modules.
//!
//! Every tool lives in its own file and implements the `Tool` trait. Adding a
//! new tool means adding a module here and one line in `register_all`.

pub mod process_manager;
pub mod startup_manager;
pub mod service_manager;
pub mod battery;
pub mod hardware_info;
pub mod windows_cleanup;
pub mod ping;
pub mod traceroute;
pub mod dns_lookup;
pub mod ip_lookup;
pub mod port_checker;
pub mod wifi_analyzer;
pub mod speed_test;
pub mod dns_changer;
pub mod file_converter;
pub mod batch_rename;
pub mod duplicate_finder;
pub mod ocr;
pub mod archive_manager;
pub mod file_hash;
pub mod disk_analyzer;
pub mod json_formatter;
pub mod jwt_decoder;
pub mod regex_tester;
pub mod api_client;
pub mod sql_formatter;
pub mod encoding_tools;
pub mod qr_generator;
pub mod password_generator;
pub mod clipboard_manager;
pub mod color_picker;
pub mod screenshot;
pub mod unit_converter;
pub mod game_library;
pub mod fps_monitor;
pub mod hardware_monitor;
pub mod game_booster;
pub mod game_launcher;
pub mod gaming_network;
pub mod game_capture;
pub mod gaming_profiles;
pub mod game_storage;
pub mod benchmark;

use crate::registry::Registry;

/// Register every built-in tool.
pub fn register_all(registry: &mut Registry) {
    process_manager::register(registry);
    startup_manager::register(registry);
    service_manager::register(registry);
    battery::register(registry);
    hardware_info::register(registry);
    windows_cleanup::register(registry);
    ping::register(registry);
    traceroute::register(registry);
    dns_lookup::register(registry);
    ip_lookup::register(registry);
    port_checker::register(registry);
    wifi_analyzer::register(registry);
    speed_test::register(registry);
    dns_changer::register(registry);
    file_converter::register(registry);
    batch_rename::register(registry);
    duplicate_finder::register(registry);
    ocr::register(registry);
    archive_manager::register(registry);
    file_hash::register(registry);
    disk_analyzer::register(registry);
    json_formatter::register(registry);
    jwt_decoder::register(registry);
    regex_tester::register(registry);
    api_client::register(registry);
    sql_formatter::register(registry);
    encoding_tools::register(registry);
    qr_generator::register(registry);
    password_generator::register(registry);
    clipboard_manager::register(registry);
    color_picker::register(registry);
    screenshot::register(registry);
    unit_converter::register(registry);
    game_library::register(registry);
    fps_monitor::register(registry);
    hardware_monitor::register(registry);
    game_booster::register(registry);
    game_launcher::register(registry);
    gaming_network::register(registry);
    game_capture::register(registry);
    gaming_profiles::register(registry);
    game_storage::register(registry);
    benchmark::register(registry);
}
