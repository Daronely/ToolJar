//! Unit Converter tool.
//!
//! Converts between units of twelve categories. Both sides are editable, the
//! unit picker is searchable and the result is rounded to a chosen number of
//! decimals so no floating point noise is shown.

use egui::{Align, Layout, RichText, Sense, Ui};

use crate::icons;
use crate::registry::Registry;
use crate::theme::{self, font, palette};
use crate::tool::{Tab, Tool, ToolCtx, ToolInfo};
use crate::ui;

#[derive(Clone, Copy)]
struct Unit {
    name: &'static str,
    symbol: &'static str,
    /// How many base units one of this unit is worth.
    factor: f64,
}

#[derive(Clone, Copy)]
struct Common {
    from: &'static str,
    to: &'static str,
    value: f64,
}

const fn unit(name: &'static str, symbol: &'static str, factor: f64) -> Unit {
    Unit {
        name,
        symbol,
        factor,
    }
}

const LENGTH: &[Unit] = &[
    unit("Millimetre", "mm", 0.001),
    unit("Centimetre", "cm", 0.01),
    unit("Metre", "m", 1.0),
    unit("Kilometre", "km", 1000.0),
    unit("Inch", "in", 0.0254),
    unit("Foot", "ft", 0.3048),
    unit("Yard", "yd", 0.9144),
    unit("Mile", "mi", 1609.344),
    unit("Nautical mile", "nmi", 1852.0),
];

const MASS: &[Unit] = &[
    unit("Milligram", "mg", 0.000001),
    unit("Gram", "g", 0.001),
    unit("Kilogram", "kg", 1.0),
    unit("Tonne", "t", 1000.0),
    unit("Ounce", "oz", 0.028_349_523_125),
    unit("Pound", "lb", 0.453_592_37),
    unit("Stone", "st", 6.350_293_18),
];

// Temperature is not linear, the factors are unused.
const TEMPERATURE: &[Unit] = &[
    unit("Celsius", "C", 1.0),
    unit("Fahrenheit", "F", 1.0),
    unit("Kelvin", "K", 1.0),
];

const VOLUME: &[Unit] = &[
    unit("Millilitre", "ml", 0.001),
    unit("Litre", "l", 1.0),
    unit("Cubic metre", "m3", 1000.0),
    unit("Teaspoon", "tsp", 0.004_928_921_593_75),
    unit("Tablespoon", "tbsp", 0.014_786_764_781_25),
    unit("Fluid ounce", "fl oz", 0.029_573_529_562_5),
    unit("Cup", "cup", 0.236_588_236_5),
    unit("Pint", "pt", 0.473_176_473),
    unit("Gallon", "gal", 3.785_411_784),
];

const AREA: &[Unit] = &[
    unit("Square millimetre", "mm2", 0.000_001),
    unit("Square centimetre", "cm2", 0.000_1),
    unit("Square metre", "m2", 1.0),
    unit("Hectare", "ha", 10_000.0),
    unit("Square kilometre", "km2", 1_000_000.0),
    unit("Square inch", "in2", 0.000_645_16),
    unit("Square foot", "ft2", 0.092_903_04),
    unit("Acre", "acre", 4046.856_422_4),
    unit("Square mile", "mi2", 2_589_988.110_336),
];

const SPEED: &[Unit] = &[
    unit("Metre per second", "m/s", 1.0),
    unit("Kilometre per hour", "km/h", 0.277_777_777_777_777_8),
    unit("Mile per hour", "mph", 0.447_04),
    unit("Knot", "kn", 0.514_444_444_444_444_5),
    unit("Foot per second", "ft/s", 0.3048),
];

const TIME: &[Unit] = &[
    unit("Nanosecond", "ns", 0.000_000_001),
    unit("Microsecond", "us", 0.000_001),
    unit("Millisecond", "ms", 0.001),
    unit("Second", "s", 1.0),
    unit("Minute", "min", 60.0),
    unit("Hour", "h", 3600.0),
    unit("Day", "d", 86_400.0),
    unit("Week", "wk", 604_800.0),
    unit("Year", "yr", 31_556_952.0),
];

const STORAGE: &[Unit] = &[
    unit("Bit", "bit", 0.125),
    unit("Byte", "B", 1.0),
    unit("Kilobyte", "kB", 1000.0),
    unit("Megabyte", "MB", 1_000_000.0),
    unit("Gigabyte", "GB", 1_000_000_000.0),
    unit("Terabyte", "TB", 1_000_000_000_000.0),
    unit("Petabyte", "PB", 1_000_000_000_000_000.0),
    unit("Kibibyte", "KiB", 1024.0),
    unit("Mebibyte", "MiB", 1_048_576.0),
    unit("Gibibyte", "GiB", 1_073_741_824.0),
    unit("Tebibyte", "TiB", 1_099_511_627_776.0),
];

const PRESSURE: &[Unit] = &[
    unit("Pascal", "Pa", 1.0),
    unit("Kilopascal", "kPa", 1000.0),
    unit("Megapascal", "MPa", 1_000_000.0),
    unit("Bar", "bar", 100_000.0),
    unit("Millibar", "mbar", 100.0),
    unit("Atmosphere", "atm", 101_325.0),
    unit("Pound per square inch", "psi", 6894.757_293_168),
    unit("Millimetre of mercury", "mmHg", 133.322_387_415),
    unit("Torr", "torr", 133.322_368_421),
];

const ENERGY: &[Unit] = &[
    unit("Joule", "J", 1.0),
    unit("Kilojoule", "kJ", 1000.0),
    unit("Calorie", "cal", 4.184),
    unit("Kilocalorie", "kcal", 4184.0),
    unit("Watt hour", "Wh", 3600.0),
    unit("Kilowatt hour", "kWh", 3_600_000.0),
    unit("Electronvolt", "eV", 1.602_176_634e-19),
    unit("British thermal unit", "BTU", 1055.055_852_62),
    unit("Foot pound", "ft-lb", 1.355_817_948_331_4),
];

const ANGLE: &[Unit] = &[
    unit("Degree", "deg", 1.0),
    unit("Radian", "rad", 57.295_779_513_082_32),
    unit("Gradian", "grad", 0.9),
    unit("Arcminute", "arcmin", 0.016_666_666_666_666_666),
    unit("Arcsecond", "arcsec", 0.000_277_777_777_777_777_8),
    unit("Turn", "turn", 360.0),
];

const FREQUENCY: &[Unit] = &[
    unit("Hertz", "Hz", 1.0),
    unit("Kilohertz", "kHz", 1000.0),
    unit("Megahertz", "MHz", 1_000_000.0),
    unit("Gigahertz", "GHz", 1_000_000_000.0),
    unit("Revolution per minute", "rpm", 0.016_666_666_666_666_666),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Length,
    Mass,
    Temperature,
    Volume,
    Area,
    Speed,
    Time,
    Storage,
    Pressure,
    Energy,
    Angle,
    Frequency,
}

impl Category {
    const ALL: [Category; 12] = [
        Category::Length,
        Category::Mass,
        Category::Temperature,
        Category::Volume,
        Category::Area,
        Category::Speed,
        Category::Time,
        Category::Storage,
        Category::Pressure,
        Category::Energy,
        Category::Angle,
        Category::Frequency,
    ];

    fn title(self) -> &'static str {
        match self {
            Category::Length => "Length",
            Category::Mass => "Mass",
            Category::Temperature => "Temperature",
            Category::Volume => "Volume",
            Category::Area => "Area",
            Category::Speed => "Speed",
            Category::Time => "Time",
            Category::Storage => "Digital storage",
            Category::Pressure => "Pressure",
            Category::Energy => "Energy",
            Category::Angle => "Angle",
            Category::Frequency => "Frequency",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Category::Length => "ruler",
            Category::Mass => "package",
            Category::Temperature => "thermometer",
            Category::Volume => "boxes",
            Category::Area => "layout-grid",
            Category::Speed => "gauge",
            Category::Time => "clock",
            Category::Storage => "hard-drive",
            Category::Pressure => "activity",
            Category::Energy => "zap",
            Category::Angle => "rotate-ccw",
            Category::Frequency => "signal",
        }
    }

    fn units(self) -> &'static [Unit] {
        match self {
            Category::Length => LENGTH,
            Category::Mass => MASS,
            Category::Temperature => TEMPERATURE,
            Category::Volume => VOLUME,
            Category::Area => AREA,
            Category::Speed => SPEED,
            Category::Time => TIME,
            Category::Storage => STORAGE,
            Category::Pressure => PRESSURE,
            Category::Energy => ENERGY,
            Category::Angle => ANGLE,
            Category::Frequency => FREQUENCY,
        }
    }

    fn common(self) -> &'static [Common] {
        match self {
            Category::Length => &[
                Common {
                    from: "km",
                    to: "mi",
                    value: 1.0,
                },
                Common {
                    from: "cm",
                    to: "in",
                    value: 10.0,
                },
                Common {
                    from: "m",
                    to: "ft",
                    value: 1.0,
                },
                Common {
                    from: "mi",
                    to: "km",
                    value: 1.0,
                },
            ],
            Category::Mass => &[
                Common {
                    from: "kg",
                    to: "lb",
                    value: 1.0,
                },
                Common {
                    from: "g",
                    to: "oz",
                    value: 100.0,
                },
                Common {
                    from: "lb",
                    to: "kg",
                    value: 1.0,
                },
                Common {
                    from: "st",
                    to: "kg",
                    value: 1.0,
                },
            ],
            Category::Temperature => &[
                Common {
                    from: "C",
                    to: "F",
                    value: 0.0,
                },
                Common {
                    from: "F",
                    to: "C",
                    value: 68.0,
                },
                Common {
                    from: "C",
                    to: "K",
                    value: 25.0,
                },
            ],
            Category::Volume => &[
                Common {
                    from: "l",
                    to: "gal",
                    value: 1.0,
                },
                Common {
                    from: "ml",
                    to: "fl oz",
                    value: 500.0,
                },
                Common {
                    from: "cup",
                    to: "ml",
                    value: 1.0,
                },
                Common {
                    from: "tbsp",
                    to: "tsp",
                    value: 1.0,
                },
            ],
            Category::Area => &[
                Common {
                    from: "m2",
                    to: "ft2",
                    value: 1.0,
                },
                Common {
                    from: "ha",
                    to: "acre",
                    value: 1.0,
                },
                Common {
                    from: "km2",
                    to: "mi2",
                    value: 1.0,
                },
            ],
            Category::Speed => &[
                Common {
                    from: "km/h",
                    to: "mph",
                    value: 100.0,
                },
                Common {
                    from: "m/s",
                    to: "km/h",
                    value: 1.0,
                },
                Common {
                    from: "kn",
                    to: "km/h",
                    value: 1.0,
                },
            ],
            Category::Time => &[
                Common {
                    from: "h",
                    to: "min",
                    value: 1.0,
                },
                Common {
                    from: "d",
                    to: "h",
                    value: 1.0,
                },
                Common {
                    from: "yr",
                    to: "d",
                    value: 1.0,
                },
                Common {
                    from: "ms",
                    to: "s",
                    value: 1000.0,
                },
            ],
            Category::Storage => &[
                Common {
                    from: "GB",
                    to: "GiB",
                    value: 1.0,
                },
                Common {
                    from: "MB",
                    to: "kB",
                    value: 1.0,
                },
                Common {
                    from: "B",
                    to: "bit",
                    value: 1.0,
                },
                Common {
                    from: "TB",
                    to: "GB",
                    value: 1.0,
                },
            ],
            Category::Pressure => &[
                Common {
                    from: "bar",
                    to: "psi",
                    value: 1.0,
                },
                Common {
                    from: "atm",
                    to: "kPa",
                    value: 1.0,
                },
                Common {
                    from: "mmHg",
                    to: "Pa",
                    value: 760.0,
                },
            ],
            Category::Energy => &[
                Common {
                    from: "kWh",
                    to: "kJ",
                    value: 1.0,
                },
                Common {
                    from: "kcal",
                    to: "kJ",
                    value: 100.0,
                },
                Common {
                    from: "J",
                    to: "cal",
                    value: 100.0,
                },
            ],
            Category::Angle => &[
                Common {
                    from: "deg",
                    to: "rad",
                    value: 180.0,
                },
                Common {
                    from: "rad",
                    to: "deg",
                    value: 1.0,
                },
                Common {
                    from: "turn",
                    to: "deg",
                    value: 1.0,
                },
            ],
            Category::Frequency => &[
                Common {
                    from: "GHz",
                    to: "MHz",
                    value: 1.0,
                },
                Common {
                    from: "Hz",
                    to: "rpm",
                    value: 60.0,
                },
                Common {
                    from: "MHz",
                    to: "kHz",
                    value: 1.0,
                },
            ],
        }
    }

    fn index_of(self, symbol: &str) -> Option<usize> {
        self.units().iter().position(|unit| unit.symbol == symbol)
    }
}

fn convert_temperature(value: f64, from: usize, to: usize) -> f64 {
    let kelvin = match from {
        0 => value + 273.15,
        1 => (value - 32.0) * 5.0 / 9.0 + 273.15,
        _ => value,
    };
    match to {
        0 => kelvin - 273.15,
        1 => (kelvin - 273.15) * 9.0 / 5.0 + 32.0,
        _ => kelvin,
    }
}

fn convert(category: Category, value: f64, from: usize, to: usize) -> f64 {
    if category == Category::Temperature {
        return convert_temperature(value, from, to);
    }
    let units = category.units();
    let source = units.get(from).map(|unit| unit.factor).unwrap_or(1.0);
    let target = units.get(to).map(|unit| unit.factor).unwrap_or(1.0);
    if target == 0.0 {
        return f64::NAN;
    }
    value * source / target
}

fn parse_value(text: &str) -> Option<f64> {
    let mut cleaned: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect();
    if cleaned.contains(',') && !cleaned.contains('.') {
        cleaned = cleaned.replace(',', ".");
    }
    cleaned
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

/// Format a number without floating point noise.
fn format_value(value: f64, precision: usize) -> String {
    if !value.is_finite() {
        return "-".to_string();
    }
    let magnitude = value.abs();
    if magnitude != 0.0 && (magnitude >= 1e12 || magnitude < 1e-7) {
        return format!("{:.*e}", precision.min(6), value);
    }
    let text = format!("{:.*}", precision, value);
    let trimmed = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    };
    if trimmed.is_empty() || trimmed == "-" {
        "0".to_string()
    } else if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed
    }
}

pub struct UnitConverter {
    category: Category,
    units: [usize; 2],
    values: [String; 2],
    /// Side that was edited last, the other one is derived from it.
    last: usize,
    precision: usize,
    query: String,
    /// Side the unit picker writes to.
    active_side: usize,
}

impl Default for UnitConverter {
    fn default() -> Self {
        let mut tool = Self {
            category: Category::Length,
            units: [2, 3],
            values: ["1".to_string(), String::new()],
            last: 0,
            precision: 4,
            query: String::new(),
            active_side: 0,
        };
        tool.recompute(0);
        tool
    }
}

impl UnitConverter {
    fn recompute(&mut self, from: usize) {
        let to = if from == 0 { 1 } else { 0 };
        let Some(value) = parse_value(&self.values[from]) else {
            self.values[to] = String::new();
            return;
        };
        let result = convert(self.category, value, self.units[from], self.units[to]);
        self.values[to] = format_value(result, self.precision);
    }

    fn set_category(&mut self, category: Category) {
        if self.category == category {
            return;
        }
        self.category = category;
        let count = category.units().len();
        self.units = [0, if count > 1 { 1 } else { 0 }];
        self.query.clear();
        self.recompute(self.last);
    }

    fn swap(&mut self) {
        self.units.swap(0, 1);
        self.values.swap(0, 1);
        self.recompute(self.last);
    }

    fn apply_common(&mut self, common: Common) {
        let from = self.category.index_of(common.from);
        let to = self.category.index_of(common.to);
        if let (Some(from), Some(to)) = (from, to) {
            self.units = [from, to];
            self.last = 0;
            self.values[0] = format_value(common.value, self.precision);
            self.recompute(0);
        }
    }
}

impl Tool for UnitConverter {
    fn info(&self) -> ToolInfo {
        ToolInfo::new(
            "unit-converter",
            "Unit Converter",
            "Convert between units of length, mass and more",
            "ruler",
            Tab::More,
        )
        .with_keywords(&["units", "convert", "temperature", "weight", "distance"])
    }

    fn ui(&mut self, ui: &mut Ui, _ctx: &mut ToolCtx) {
        let p = palette();
        let mut edited: Option<usize> = None;
        let mut structural_change = false;
        let mut picked: Option<usize> = None;
        let mut apply: Option<Common> = None;

        ui::scroll_area(ui, "unit_converter", |ui| {
            ui::card(ui, |ui| {
                ui::card_title(ui, "Category");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for category in Category::ALL {
                        let selected = self.category == category;
                        let response = ui.add(
                            egui::Button::new(RichText::new(category.title()).color(if selected {
                                p.on_accent
                            } else {
                                p.text
                            }))
                            .fill(if selected { p.accent } else { p.card })
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                if selected { p.accent } else { p.border },
                            ))
                            .rounding(theme::rounding(theme::radius())),
                        );
                        if response.clicked() {
                            self.set_category(category);
                            structural_change = true;
                        }
                    }
                });
            });
            ui.add_space(10.0);

            let wide = ui.available_width() > 700.0;
            let convert_card = |ui: &mut Ui,
                                this: &mut UnitConverter,
                                edited: &mut Option<usize>,
                                structural: &mut bool| {
                let p = palette();
                ui::card(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::show(ui, this.category.icon(), 16.0, p.accent);
                        ui::card_title(ui, "Convert");
                    });
                    ui.add_space(6.0);
                    for side in 0..2 {
                        let list = this.category.units();
                        let current = list.get(this.units[side]).copied();
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(if side == 0 { "From" } else { "To" }).color(p.muted),
                            );
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut this.values[side])
                                    .desired_width(160.0)
                                    .font(theme::mono(14.0))
                                    .hint_text("Value"),
                            );
                            if response.changed() {
                                *edited = Some(side);
                            }
                            let name = current
                                .map(|unit| format!("{} ({})", unit.name, unit.symbol))
                                .unwrap_or_default();
                            if ui::secondary_button(ui, &name).clicked() {
                                this.active_side = side;
                            }
                        });
                        if side == 0 {
                            ui.horizontal(|ui| {
                                if ui::icon_button(ui, "arrow-right-left", "Swap the two units")
                                    .clicked()
                                {
                                    this.swap();
                                    *structural = true;
                                }
                                ui.label(
                                    RichText::new("Swap")
                                        .font(font(12.0, "medium"))
                                        .color(p.faint),
                                );
                            });
                        }
                    }
                    ui.add_space(6.0);
                    ui::section_label(ui, "Decimals");
                    ui.horizontal_wrapped(|ui| {
                        for decimals in 0..=6usize {
                            ui.selectable_value(
                                &mut this.precision,
                                decimals,
                                decimals.to_string(),
                            );
                        }
                    });
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new("Type in either field, the other one follows.")
                            .font(font(12.0, "medium"))
                            .color(p.faint),
                    );
                });
            };

            let picker_card =
                |ui: &mut Ui, this: &mut UnitConverter, picked: &mut Option<usize>| {
                    let p = palette();
                    ui::card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui::card_title(ui, "Units");
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.selectable_value(&mut this.active_side, 1, "To");
                                ui.selectable_value(&mut this.active_side, 0, "From");
                            });
                        });
                        ui.add_space(4.0);
                        ui::search_field(ui, &mut this.query, "Search units", 200.0);
                        ui.add_space(6.0);
                        let query = this.query.trim().to_lowercase();
                        let list = this.category.units();
                        let mut shown = 0;
                        for (index, unit) in list.iter().enumerate() {
                            let matches = query.is_empty()
                                || unit.name.to_lowercase().contains(&query)
                                || unit.symbol.to_lowercase().contains(&query);
                            if !matches {
                                continue;
                            }
                            shown += 1;
                            let selected = this.units[this.active_side] == index;
                            ui.horizontal(|ui| {
                                let label = ui.add(
                                    egui::Label::new(
                                        RichText::new(unit.name)
                                            .color(if selected { p.accent } else { p.text })
                                            .font(font(
                                                13.0,
                                                if selected { "semibold" } else { "medium" },
                                            )),
                                    )
                                    .sense(Sense::click()),
                                );
                                if label.clicked() {
                                    *picked = Some(index);
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(unit.symbol)
                                            .font(theme::mono(12.0))
                                            .color(p.muted),
                                    );
                                    if selected {
                                        ui::badge(ui, "Selected", p.accent);
                                    }
                                });
                            });
                        }
                        if shown == 0 {
                            ui.label(RichText::new("No unit matches the search.").color(p.muted));
                        }
                    });
                };

            if wide {
                ui::split_columns(ui, 2, |column, index| match index {
                    0 => {
                        convert_card(column, self, &mut edited, &mut structural_change);
                    }

                    1 => {
                        picker_card(column, self, &mut picked);
                    }

                    _ => {}
                });
            } else {
                convert_card(ui, self, &mut edited, &mut structural_change);
                picker_card(ui, self, &mut picked);
            }
            ui.add_space(10.0);

            ui::card(ui, |ui| {
                ui::card_title(ui, "Common conversions");
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("Quick pairs for {}.", self.category.title()))
                        .font(font(12.0, "medium"))
                        .color(p.muted),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for common in self.category.common() {
                        let text = format!(
                            "{} {} to {}",
                            format_value(common.value, self.precision),
                            common.from,
                            common.to
                        );
                        if ui::secondary_button(ui, &text).clicked() {
                            apply = Some(*common);
                        }
                    }
                });
            });
        });

        if let Some(side) = edited {
            self.last = side;
        }
        if let Some(index) = picked {
            if index < self.category.units().len() {
                self.units[self.active_side] = index;
                structural_change = true;
            }
        }
        if let Some(common) = apply {
            self.apply_common(common);
        } else if edited.is_some() || structural_change {
            self.recompute(self.last);
        }
    }
}

pub fn register(registry: &mut Registry) {
    registry.register(Box::new(UnitConverter::default()));
}
