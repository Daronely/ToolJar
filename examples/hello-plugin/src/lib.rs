//! Minimal ToolJar plugin: build it, drop the library into the `plugins`
//! folder next to ToolJar and the tool shows up on the More tab.

use tooljar_plugin_api::{declare_plugin, HostApi, PluginTool};

#[derive(Default)]
struct HelloTool {
    clicks: u32,
}

impl PluginTool for HelloTool {
    const ID: &'static str = "hello-plugin";
    const NAME: &'static str = "Hello Plugin";
    const DESCRIPTION: &'static str = "Example tool that shows how plugins work";
    const ICON: &'static str = "package";
    const TAB: &'static str = "more";

    fn ui(&mut self, ui: &mut egui::Ui, host: &HostApi) {
        ui.heading("Hello from a plugin");
        ui.label("This tool was loaded from a shared library at start-up.");
        ui.add_space(8.0);
        if ui.button("Click me").clicked() {
            self.clicks += 1;
            host.log(0, "hello plugin button clicked");
        }
        ui.label(format!("Clicked {} time(s)", self.clicks));
    }
}

declare_plugin! {
    name: "Hello Plugin",
    version: "0.1.0",
    author: "ToolJar",
    description: "Reference plugin used by the documentation",
    tools: [HelloTool]
}
