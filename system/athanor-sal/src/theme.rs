//! Colours and metrics. The toolkit does not read any desktop setting itself: the application
//! fills a [`Theme`] (Athanor's shell from `athanor-style`) and hands it to the [`crate::Ui`].

/// A straight-alpha sRGB colour, 8 bits per channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgba(pub [u8; 4]);

impl Rgba {
    /// An opaque colour from its red, green and blue channels.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self([r, g, b, 255])
    }
}

/// The colours and sizes every widget draws with, in logical pixels. New fields are added over
/// time: start from [`Theme::default`] and set the fields that differ.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Theme {
    /// The window's background.
    pub background: Rgba,
    /// The fill of controls: buttons, window buttons, unselected toggles and the marks of
    /// unchecked checks and switches.
    pub surface: Rgba,
    /// The colour of text on the background.
    pub text: Rgba,
    /// The colour of the active toggle and of the primary marks.
    pub accent: Rgba,
    /// Text and marks drawn on the accent, and a slider's knob.
    pub on_accent: Rgba,
    /// The sheet of what holds content: text fields, lists and the rows they fill, as GTK's
    /// `view_bg_color`. A dark variant sets it dark, under its light text.
    pub view: Rgba,
    /// The outline of controls.
    pub border: Rgba,
    /// The title bar the window draws itself: Calmo's `bar` token, light variant.
    pub title_bar: Rgba,
    /// The focus ring around the focused widget.
    pub focus: Rgba,
    /// The size of text, in logical pixels.
    pub font_size: f32,
    /// The space between a control's edge and its content.
    pub padding: f32,
    /// Around the window's content, under the title bar.
    pub margin: f32,
    /// Between the children of a column: the window's sections.
    pub section_gap: f32,
    /// Between the children of a group or a row.
    pub gap: f32,
    /// The corner radius of controls.
    pub radius: f32,
    /// The thickness of the focus ring.
    pub focus_width: f32,
    /// The width of a text field, which clips its text, of a text area and of a slider.
    pub field_width: f32,
    /// The fill behind an island's children: Calmo's `bar` token, light variant.
    pub island: Rgba,
    /// The corner radius of an island's fill.
    pub island_radius: f32,
    /// Between an island's fill and its children.
    pub island_padding: f32,
    /// The width of the line around an island's fill, in the border colour, inside the fill as
    /// the outline of GTK's popover. 0, the default, draws none.
    pub island_border: f32,
    /// How far the arrow of an island marked by [`crate::Ui::set_arrow`] stands out of its
    /// fill, its base twice as wide, as the arrow of GTK's popover. 0, the default, draws none.
    pub island_arrow: f32,
    /// The smallest width and height of an icon button.
    pub button_min: f32,
    /// The part of a level beyond its full mark: Calmo's `warn` token, light variant.
    pub warning: Rgba,
    /// The font family text is set in, ahead of the system's sans-serif, as GTK's
    /// `font-family`. `None`, the default, keeps the system's sans-serif; a family the system
    /// lacks is skipped.
    pub font_family: Option<String>,
    /// The width of the outline of buttons and toggles, drawn in the border colour and in the
    /// accent for the active toggle, as GTK's `border` on a button. 0, the default, draws none.
    pub control_border: f32,
    /// The smallest height of a button or a toggle inside its outline, as GTK's `min-height`.
    /// 0, the default, lets its text and padding set it.
    pub control_min_height: f32,
    /// How the title bar draws its title and its buttons.
    pub title_bar_style: TitleBarStyle,
    /// The title bar's height in logical pixels, never less than its buttons', as GTK's header
    /// bar has a height of its own. `None`, the default, sizes it from its buttons and the
    /// padding.
    pub title_bar_height: Option<f32>,
    /// Shapes drawn under every widget, over the background, as a wallpaper drawn at any size:
    /// see [`Backdrop`]. `None`, the default, draws the background alone.
    pub backdrop: Option<Backdrop>,
}

/// A picture of shapes under a surface's widgets: a linear gradient, then discs about one
/// centre, laid on a canvas of `aspect` that is scaled to cover the surface and centred on it,
/// as a wallpaper zoomed to fill an output. Drawn from its numbers at the surface's size and
/// scale, it holds no pixels and has no decoder.
#[derive(Clone, Debug, PartialEq)]
pub struct Backdrop {
    /// The canvas's width over its height.
    pub aspect: f32,
    /// The gradient's two colours, from its start to its end.
    pub gradient: [Rgba; 2],
    /// The gradient's direction in degrees, as CSS's `linear-gradient`: 0 runs to the top, 90
    /// to the right. It spans the canvas: its ends are where the lines through the canvas's
    /// corners, square to the direction, cross the line through the centre.
    pub angle: f32,
    /// The discs' centre, in fractions of the canvas's width and height; it may lie outside.
    pub center: [f32; 2],
    /// Each disc's radius, in fractions of the distance from the centre to the farthest corner
    /// of the canvas, and its colour, whose alpha composites it over what is under it. They are
    /// drawn in this order: the largest first, for discs that rise from the centre.
    pub discs: Vec<(f32, Rgba)>,
}

/// How the title bar the window draws itself shows its title and its buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum TitleBarStyle {
    /// A regular title and round, filled buttons: the toolkit's own look.
    #[default]
    Round,
    /// A bold title and bare marks, filled only under the pointer: GTK's header bar.
    Bare,
}

/// The colours a switch is drawn in: see [`Theme::switch_colours`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchColours {
    /// The fill of the track.
    pub track: Rgba,
    /// The line around the track.
    pub outline: Rgba,
    /// The knob.
    pub knob: Rgba,
}

impl Theme {
    /// The colours of a switch, on when `active`, under the pointer when `hovered`. The track is
    /// the accent when on and the surface when off, a little toward the knob under the pointer;
    /// the knob is the on-accent colour when on and the text colour when off; the outline is the
    /// text colour in both states. A theme holds its text at 4.5:1 on every ground it draws text
    /// on, so the outline bounds the track at WCAG's 3:1 for a control (1.4.11) on any ground
    /// and with any accent, and the off knob reads on the surface (#1890).
    pub fn switch_colours(&self, active: bool, hovered: bool) -> SwitchColours {
        let (track, knob) = if active {
            (self.accent, self.on_accent)
        } else {
            (self.surface, self.text)
        };
        SwitchColours {
            track: if hovered {
                crate::render::mix(track, knob, crate::render::HOVER)
            } else {
                track
            },
            outline: self.text,
            knob,
        }
    }

    /// The colours of a check's box, checked when `active`, under the pointer when `hovered`. The
    /// box is filled in the accent when checked and the surface when not, a little toward its ink
    /// under the pointer; the tick is the on-accent colour; the outline is the text colour in both
    /// states, as a switch's ([`Theme::switch_colours`]): the border colour stood at 1.19:1 to
    /// 1.39:1 on the fills a check is drawn on in Calmo's Light (`chip`, `surf2`, `surf`), 1.16:1
    /// to 1.53:1 in Dark and 1.48:1 to 1.84:1 on Sal's default theme, and no accent token bounds
    /// the checked box at WCAG's 3:1 for a control (1.4.11) on every ground, while the text holds
    /// 4.5:1 on each (#1909).
    pub fn check_colours(&self, active: bool, hovered: bool) -> CheckColours {
        let (fill, ink) = if active {
            (self.accent, self.on_accent)
        } else {
            (self.surface, self.text)
        };
        CheckColours {
            fill: if hovered {
                crate::render::mix(fill, ink, crate::render::HOVER)
            } else {
                fill
            },
            outline: self.text,
            tick: self.on_accent,
        }
    }
}

impl Theme {
    /// The colours of a radio's disc, chosen when `active`, under the pointer when `hovered`, its
    /// dot in `tick`: a check's box's ([`Theme::check_colours`]), as GTK fills a chosen radio
    /// in the accent with a dot in its ink. The border colour's ring stood at 1.16:1 to 1.53:1
    /// on the grounds a radio is drawn on in Calmo's Light and Dark, and the accent's dot on
    /// the surface at 2.24:1 to 2.96:1 in Dark, under WCAG's 3:1 for a control (1.4.11) (#1927).
    pub fn radio_colours(&self, active: bool, hovered: bool) -> CheckColours {
        self.check_colours(active, hovered)
    }
}

/// The colours an output of an arrangement is drawn in: see [`Theme::output_colours`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputColours {
    /// The fill of the rectangle.
    pub fill: Rgba,
    /// The line around the rectangle.
    pub outline: Rgba,
    /// The label.
    pub label: Rgba,
}

impl Theme {
    /// The colours of an output of an arrangement, the selected one when `selected`: in the
    /// surface with the text colour when not, and the two swapped when selected, so the label
    /// holds the 4.5:1 of text (WCAG 1.4.3) in both, which the on-accent ink on the accent
    /// does not in every variant; outlined in the text colour, which bounds it at WCAG's 3:1
    /// for a control (1.4.11) on any ground, as a check's box ([`Theme::check_colours`]).
    pub fn output_colours(&self, selected: bool) -> OutputColours {
        let (fill, label) = if selected {
            (self.text, self.surface)
        } else {
            (self.surface, self.text)
        };
        OutputColours {
            fill,
            outline: self.text,
            label,
        }
    }
}

/// The colours a check's box is drawn in: see [`Theme::check_colours`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckColours {
    /// The fill of the box.
    pub fill: Rgba,
    /// The line around the box.
    pub outline: Rgba,
    /// The tick of a checked box.
    pub tick: Rgba,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: Rgba::rgb(0xf6, 0xf5, 0xf4),
            surface: Rgba::rgb(0xe8, 0xe6, 0xe3),
            text: Rgba::rgb(0x24, 0x1f, 0x31),
            accent: Rgba::rgb(0x81, 0x3d, 0x9c),
            on_accent: Rgba::rgb(0xff, 0xff, 0xff),
            view: Rgba::rgb(0xff, 0xff, 0xff),
            border: Rgba::rgb(0xc0, 0xbf, 0xbc),
            title_bar: Rgba::rgb(0xfb, 0xfc, 0xfd),
            focus: Rgba::rgb(0x81, 0x3d, 0x9c),
            font_size: 15.0,
            padding: 10.0,
            margin: 10.0,
            section_gap: 8.0,
            gap: 8.0,
            radius: 9.0,
            focus_width: 2.0,
            field_width: 240.0,
            island: Rgba::rgb(0xfb, 0xfc, 0xfd),
            island_radius: 10.0,
            island_padding: 4.0,
            island_border: 0.0,
            island_arrow: 0.0,
            button_min: 32.0,
            warning: Rgba::rgb(0xa3, 0x6a, 0x00),
            font_family: None,
            control_border: 0.0,
            control_min_height: 0.0,
            title_bar_style: TitleBarStyle::Round,
            title_bar_height: None,
            backdrop: None,
        }
    }
}
