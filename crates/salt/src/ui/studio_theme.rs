//! The Studio Theme settings: custom colors patched into Studio, and
//! the script editor and output fonts.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gdk, pango};

use crate::config::StudioTheme;
use crate::core::Core;
use crate::i18n::l;
use crate::skin::{self, Rgb};

fn rgba(c: Rgb) -> gdk::RGBA {
	gdk::RGBA::new(c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0, 1.0)
}

fn from_rgba(c: &gdk::RGBA) -> Rgb {
	let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
	[b(c.red()), b(c.green()), b(c.blue())]
}

/// Changes the theme settings and saves them.
fn edit(core: &Core, f: impl FnOnce(&mut StudioTheme)) {
	f(&mut core.cfg.write().unwrap().studio_theme);
	super::manager::save(core);
}

fn reset_button() -> gtk::Button {
	let b = gtk::Button::from_icon_name("edit-undo-symbolic");
	b.set_valign(gtk::Align::Center);
	b.add_css_class("flat");
	b.set_tooltip_text(Some(&l("Use Studio's color")));
	b
}

/// A row with a color button for one setting. `get` and `set` reach
/// the setting; an empty value means Studio's, shown as `default`.
fn color_row(
	core: &Arc<Core>,
	title: &str,
	default: Rgb,
	get: impl Fn(&StudioTheme) -> String,
	set: impl Fn(&mut StudioTheme, String) + 'static,
) -> adw::ActionRow {
	let row = adw::ActionRow::builder().title(title).build();
	let dialog = gtk::ColorDialog::new();
	dialog.set_with_alpha(false);
	let button = gtk::ColorDialogButton::new(Some(dialog));
	button.set_valign(gtk::Align::Center);
	let reset = reset_button();
	row.add_suffix(&reset);
	row.add_suffix(&button);
	row.set_activatable_widget(Some(&button));

	let current = get(&core.cfg().studio_theme);
	let show = {
		let row = row.clone();
		let reset = reset.clone();
		move |value: &str| {
			row.set_subtitle(&if value.is_empty() { l("Studio's color") } else { value.to_owned() });
			reset.set_visible(!value.is_empty());
		}
	};
	show(&current);
	button.set_rgba(&rgba(skin::parse_color(&current).unwrap_or(default)));

	// Set while the program changes the button, so that isn't saved.
	let quiet = Rc::new(Cell::new(false));
	let set = Rc::new(set);
	{
		let core = core.clone();
		let quiet = quiet.clone();
		let show = show.clone();
		let set = set.clone();
		button.connect_rgba_notify(move |b| {
			if quiet.get() {
				return;
			}
			let hex = skin::format_color(from_rgba(&b.rgba()));
			show(&hex);
			edit(&core, |t| set(t, hex));
		});
	}
	{
		let core = core.clone();
		let button = button.clone();
		reset.connect_clicked(move |_| {
			quiet.set(true);
			button.set_rgba(&rgba(default));
			quiet.set(false);
			show("");
			edit(&core, |t| set(t, String::new()));
		});
	}
	row
}

/// A row with a font button for a family and size setting.
fn font_row(
	core: &Arc<Core>,
	title: &str,
	get: fn(&StudioTheme) -> (String, u32),
	set: fn(&mut StudioTheme, String, u32),
) -> adw::ActionRow {
	let row = adw::ActionRow::builder().title(title).build();
	let button = gtk::FontDialogButton::new(Some(gtk::FontDialog::new()));
	button.set_level(gtk::FontLevel::Font);
	button.set_use_font(true);
	button.set_valign(gtk::Align::Center);
	let reset = gtk::Button::from_icon_name("edit-undo-symbolic");
	reset.set_valign(gtk::Align::Center);
	reset.add_css_class("flat");
	reset.set_tooltip_text(Some(&l("Use Studio's font")));
	row.add_suffix(&reset);
	row.add_suffix(&button);
	row.set_activatable_widget(Some(&button));

	let (family, size) = get(&core.cfg().studio_theme);
	let show = {
		let row = row.clone();
		let reset = reset.clone();
		move |family: &str| {
			row.set_subtitle(&if family.is_empty() { l("Studio's font") } else { String::new() });
			reset.set_visible(!family.is_empty());
		}
	};
	show(&family);
	let desc = |family: &str, size: u32| {
		let mut d = pango::FontDescription::new();
		d.set_family(if family.is_empty() { "Monospace" } else { family });
		d.set_size(size.max(1) as i32 * pango::SCALE);
		d
	};
	button.set_font_desc(&desc(&family, if size == 0 { 10 } else { size }));

	let quiet = Rc::new(Cell::new(false));
	{
		let core = core.clone();
		let quiet = quiet.clone();
		let show = show.clone();
		button.connect_font_desc_notify(move |b| {
			if quiet.get() {
				return;
			}
			let Some(d) = b.font_desc() else { return };
			let Some(family) = d.family().map(|f| f.to_string()).filter(|f| !f.is_empty()) else {
				return;
			};
			// Studio's settings hold a family and a size in points, so
			// the family can't hold the comma that separates them.
			let family = family.replace(',', " ");
			let size = if d.is_size_absolute() {
				// Pixels at 96 DPI, as points.
				(d.size() as f64 / pango::SCALE as f64 * 0.75).round() as u32
			} else {
				(d.size() as f64 / pango::SCALE as f64).round() as u32
			};
			show(&family);
			edit(&core, |t| set(t, family, size.clamp(1, 96)));
		});
	}
	{
		let core = core.clone();
		reset.connect_clicked(move |_| {
			quiet.set(true);
			button.set_font_desc(&desc("", 10));
			quiet.set(false);
			show("");
			edit(&core, |t| set(t, String::new(), 0));
		});
	}
	row
}

pub fn bind(core: &Arc<Core>, group: &adw::PreferencesGroup) {
	let theme = core.cfg().studio_theme;

	let colors = adw::ExpanderRow::builder()
		.title(l("Custom Colors"))
		.subtitle(l("Recolors the window, Properties, Output and the script editor. Explorer, the ribbon, Toolbox and the start page keep Roblox's colors"))
		.show_enable_switch(true)
		.enable_expansion(theme.custom)
		.build();
	let syntax = adw::ExpanderRow::builder()
		.title(l("Script Editor Colors"))
		.subtitle(l("Colors of code, selections and markers in scripts"))
		.sensitive(theme.custom)
		.build();
	{
		let core = core.clone();
		let syntax = syntax.clone();
		colors.connect_enable_expansion_notify(move |r| {
			let on = r.enables_expansion();
			syntax.set_sensitive(on);
			if core.cfg().studio_theme.custom != on {
				edit(&core, |t| t.custom = on);
			}
		});
	}

	let background = color_row(core, &l("Background"), skin::DEFAULT_BACKGROUND, |t| t.background.clone(), |t, v| {
		t.background = v
	});
	// One click to a true black background, for OLED screens.
	let oled = gtk::Button::with_label(&l("OLED Black"));
	oled.set_valign(gtk::Align::Center);
	oled.add_css_class("flat");
	background.add_suffix(&oled);
	{
		let background = background.clone();
		oled.connect_clicked(move |_| {
			// The row's color button is its activatable widget.
			if let Some(b) = background.activatable_widget().and_downcast::<gtk::ColorDialogButton>() {
				b.set_rgba(&rgba([0, 0, 0]));
			}
		});
	}
	colors.add_row(&background);
	colors.add_row(&color_row(core, &l("Text"), skin::DEFAULT_TEXT, |t| t.text.clone(), |t, v| t.text = v));
	colors.add_row(&color_row(core, &l("Accent"), skin::DEFAULT_ACCENT, |t| t.accent.clone(), |t, v| t.accent = v));
	colors.add_row(&color_row(
		core,
		&l("Script Editor Background"),
		skin::DEFAULT_EDITOR_BACKGROUND,
		|t| t.editor_background.clone(),
		|t, v| t.editor_background = v,
	));

	for &(key, default) in skin::SYNTAX {
		let row = color_row(
			core,
			key,
			default,
			move |t| t.syntax.get(key).cloned().unwrap_or_default(),
			move |t, v| {
				if v.is_empty() {
					t.syntax.remove(key);
				} else {
					t.syntax.insert(key.to_owned(), v);
				}
			},
		);
		syntax.add_row(&row);
	}

	group.add(&colors);
	group.add(&syntax);
	group.add(&font_row(
		core,
		&l("Script Editor Font"),
		|t| (t.editor_font.clone(), t.editor_font_size),
		|t, f, s| {
			t.editor_font = f;
			t.editor_font_size = if t.editor_font.is_empty() { 0 } else { s };
		},
	));
	group.add(&font_row(
		core,
		&l("Output Font"),
		|t| (t.output_font.clone(), t.output_font_size),
		|t, f, s| {
			t.output_font = f;
			t.output_font_size = if t.output_font.is_empty() { 0 } else { s };
		},
	));
}
