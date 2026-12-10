#!/usr/bin/env python3
"""Generate tool module stubs and src/tools/mod.rs."""
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TOOLS = os.path.join(ROOT, "src", "tools")
os.makedirs(TOOLS, exist_ok=True)

# (module, struct, id, name, description, icon, tab, keywords)
TOOL_DEFS = [
    # ---- System
    ("process_manager", "ProcessManager", "process-manager", "Process Manager",
     "Inspect, prioritise and end running processes", "activity", "System",
     ["task", "kill", "cpu", "memory", "tasks"]),
    ("startup_manager", "StartupManager", "startup-manager", "Startup Manager",
     "Control which programs start with Windows", "rocket", "System",
     ["boot", "autorun", "startup", "registry"]),
    ("service_manager", "ServiceManager", "service-manager", "Service Manager",
     "Start, stop and configure Windows services", "server", "System",
     ["services", "windows services", "daemon"]),
    ("battery", "BatteryTool", "battery", "Battery",
     "Detailed battery health, capacity and power usage", "battery-charging", "System",
     ["power", "charge", "health", "cycles"]),
    ("hardware_info", "HardwareInfo", "hardware-info", "Hardware Info",
     "CPU, memory, GPU, storage and motherboard details", "microchip", "System",
     ["specs", "system info", "gpu", "ram", "motherboard"]),
    ("windows_cleanup", "WindowsCleanup", "windows-cleanup", "Windows Cleanup",
     "Find and remove temporary and cached files", "brush", "System",
     ["clean", "temp", "cache", "disk space", "junk"]),
    # ---- Network
    ("ping", "PingTool", "ping", "Ping",
     "Measure latency and packet loss to a host", "signal", "Network",
     ["icmp", "latency", "packet loss"]),
    ("traceroute", "Traceroute", "traceroute", "Traceroute",
     "Trace the route packets take to a host", "route", "Network",
     ["hops", "trace", "route", "tracert"]),
    ("dns_lookup", "DnsLookup", "dns-lookup", "DNS Lookup",
     "Query DNS records from any resolver", "search-code", "Network",
     ["a record", "mx", "txt", "ns", "nameserver", "resolve"]),
    ("ip_lookup", "IpLookup", "ip-lookup", "IP Lookup",
     "Look up geolocation and ASN information", "map-pin", "Network",
     ["geoip", "location", "asn", "whois"]),
    ("port_checker", "PortChecker", "port-checker", "Port Checker",
     "Test whether TCP ports are reachable", "door-open", "Network",
     ["port", "scan", "tcp", "open ports"]),
    ("wifi_analyzer", "WifiAnalyzer", "wifi-analyzer", "Wi-Fi Analyzer",
     "Scan nearby networks and channel usage", "wifi", "Network",
     ["wireless", "ssid", "signal", "channels"]),
    ("speed_test", "SpeedTest", "speed-test", "Speed Test",
     "Measure download and upload throughput", "gauge", "Network",
     ["bandwidth", "internet speed", "mbps", "download"]),
    ("dns_changer", "DnsChanger", "dns-changer", "DNS Changer",
     "Switch, benchmark and flush DNS servers", "network", "Network",
     ["dns", "nameserver", "flush", "shecan", "cloudflare"]),
    # ---- Files
    ("file_converter", "FileConverter", "file-converter", "File Converter",
     "Convert images and data files between formats", "arrow-right-left", "Files",
     ["convert", "png", "jpg", "webp", "csv", "json"]),
    ("batch_rename", "BatchRename", "batch-rename", "Batch Rename",
     "Rename many files with patterns and rules", "pencil", "Files",
     ["rename", "bulk", "pattern", "files"]),
    ("duplicate_finder", "DuplicateFinder", "duplicate-finder", "Duplicate Finder",
     "Find and remove duplicate files", "copy", "Files",
     ["duplicates", "same files", "dedupe", "hash"]),
    ("ocr", "OcrTool", "ocr", "OCR",
     "Extract text from images with the Windows OCR engine", "scan-text", "Files",
     ["text recognition", "image to text", "persian", "arabic", "scan"]),
    ("archive_manager", "ArchiveManager", "archive-manager", "Archive Manager",
     "Create and extract zip and tar archives", "archive", "Files",
     ["zip", "tar", "gz", "extract", "compress"]),
    ("file_hash", "FileHash", "file-hash", "File Hash",
     "Compute and verify file checksums", "hash", "Files",
     ["md5", "sha256", "sha1", "crc32", "checksum", "blake3"]),
    ("disk_analyzer", "DiskAnalyzer", "disk-analyzer", "Disk Analyzer",
     "Find the largest files and folders on a drive", "hard-drive", "Files",
     ["largest files", "disk usage", "space", "heavy files", "who is it"]),
    # ---- Developer
    ("json_formatter", "JsonFormatter", "json-formatter", "JSON Formatter",
     "Format, validate and minify JSON", "braces", "Developer",
     ["json", "prettify", "minify", "validate"]),
    ("jwt_decoder", "JwtDecoder", "jwt-decoder", "JWT Decoder",
     "Inspect JSON Web Token headers and payloads", "key-round", "Developer",
     ["token", "jwt", "bearer", "claims"]),
    ("regex_tester", "RegexTester", "regex-tester", "Regex Tester",
     "Test regular expressions with live matches", "asterisk", "Developer",
     ["regex", "pattern", "match", "replace"]),
    ("api_client", "ApiClient", "api-client", "API Client",
     "Send HTTP requests and inspect responses", "send", "Developer",
     ["http", "rest", "request", "postman", "curl"]),
    ("sql_formatter", "SqlFormatter", "sql-formatter", "SQL Formatter",
     "Pretty print and minify SQL queries", "database", "Developer",
     ["sql", "query", "prettify"]),
    ("encoding_tools", "EncodingTools", "encoding-tools", "Encoding Tools",
     "Base64, URL, hex and HTML encoding", "binary", "Developer",
     ["base64", "url encode", "hex", "html entities", "base32"]),
    # ---- More
    ("qr_generator", "QrGenerator", "qr-generator", "QR Generator",
     "Create QR codes as SVG or PNG", "qr-code", "More",
     ["qr", "barcode", "svg"]),
    ("password_generator", "PasswordGenerator", "password-generator", "Password Generator",
     "Generate strong passwords and passphrases", "key", "More",
     ["password", "passphrase", "random", "entropy"]),
    ("clipboard_manager", "ClipboardManager", "clipboard-manager", "Clipboard Manager",
     "Browse and reuse your clipboard history", "clipboard", "More",
     ["clipboard", "paste", "history", "copy"]),
    ("color_picker", "ColorPicker", "color-picker", "Color Picker",
     "Pick colours from the screen and convert formats", "pipette", "More",
     ["color", "hex", "rgb", "hsl", "eyedropper"]),
    ("screenshot", "ScreenshotTool", "screenshot", "Screenshot",
     "Capture the screen or a region to an image", "camera", "More",
     ["capture", "screen", "png", "snip"]),
    ("unit_converter", "UnitConverter", "unit-converter", "Unit Converter",
     "Convert between units of length, mass and more", "ruler", "More",
     ["units", "convert", "temperature", "weight", "distance"]),
]

STUB = '''//! {name} tool.

use egui::Ui;

use crate::registry::Registry;
use crate::tool::{{Tab, Tool, ToolCtx, ToolInfo}};

pub struct {struct};

impl Tool for {struct} {{
    fn info(&self) -> ToolInfo {{
        ToolInfo::new("{id}", "{name}", "{description}", "{icon}", Tab::{tab})
            .with_keywords(&[{keywords}])
    }}

    fn ui(&mut self, ui: &mut Ui, _ctx: &mut ToolCtx) {{
        ui.label("{name} is not implemented yet.");
    }}
}}

pub fn register(registry: &mut Registry) {{
    registry.register(Box::new({struct}));
}}
'''

mod_lines = []
for module, struct, tid, name, description, icon, tab, keywords in TOOL_DEFS:
    path = os.path.join(TOOLS, module + ".rs")
    if not os.path.exists(path):
        with open(path, "w", encoding="utf-8") as f:
            f.write(STUB.format(
                name=name, struct=struct, id=tid, description=description,
                icon=icon, tab=tab, keywords=", ".join('"%s"' % k for k in keywords),
            ))
    mod_lines.append("pub mod %s;" % module)

register_lines = []
for module, struct, *_ in TOOL_DEFS:
    register_lines.append("    %s::register(registry);" % module)

content = (
    "//! Tool modules.\n"
    "//!\n"
    "//! Every tool lives in its own file and implements the `Tool` trait. Adding a\n"
    "//! new tool means adding a module here and one line in `register_all`.\n\n"
    + "\n".join(mod_lines)
    + "\n\nuse crate::registry::Registry;\n\n"
    "/// Register every built-in tool.\n"
    "pub fn register_all(registry: &mut Registry) {\n"
    + "\n".join(register_lines)
    + "\n}\n"
)

with open(os.path.join(TOOLS, "mod.rs"), "w", encoding="utf-8") as f:
    f.write(content)

print("generated %d tool modules" % len(TOOL_DEFS))
