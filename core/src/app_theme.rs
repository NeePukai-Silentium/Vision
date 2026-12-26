//! The look of an app's window, shared by the apps (it began in Cinemora): the shared theme (`styles.rs`),
//! the chosen theme set (`theme_sets.rs`), the font, the dark ↔ light wave (`theme_switch.rs`) and the theme block
//! of the settings (`core/ui/components/theme-picker.slint`).
//!
//! The palette is the built-in `styles.ini`, the user's changes on top (`%APPDATA%\Silentium\theme.ini` in a
//! release, `Core\tests\styles.ini` in a development build), then the chosen set unless it is the built-in one.
//! Windows tells when one of the files changes (`watch.rs`). A theme chosen in the window spreads with the wave from
//! where it was clicked, one chosen in another app with the wave from the middle; edited colors and sizes show at once.
//!
//! The app exports `Theme`, `Palette`, `Accent`, `ThemeChoice` and `ThemeCard` from its main `.slint` and includes
//! this file with `#[path = "../core/src/app_theme.rs"] mod app_theme;`.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use slint::{ComponentHandle, Global, ModelRc, SharedString, VecModel};

use crate::silentium::config::{self, IniFile};
use crate::silentium::fonts::{self, Fonts};
use crate::silentium::styles::{self, Styles};
use crate::silentium::theme_sets::{self, Choice, Choices, ThemeSet};
use crate::silentium::theme_switch::{self, Switcher};
use crate::silentium::user_theme;
use crate::{Theme, ThemeCard, ThemeChoice};

/// How soon to look again when a theme arrived while another one was spreading.
const RETRY: std::time::Duration = std::time::Duration::from_millis(200);

const STYLES_FILE: &str = r"..\..\..\Core\tests\styles.ini";

/// An app's own values from its `tests\theme.ini` (development builds only): the file, relative to the exe, and
/// what to do with its values.
pub type AppValues<C> = (&'static str, Box<dyn FnMut(&C, &[(String, String)])>);

struct Look {
    app: &'static str,
    defaults: Styles,
    built_in: Vec<(String, String)>,
    styles_file: Option<IniFile>,
    fonts: Fonts,
    user: Vec<(String, String)>,
    choices: Choices,
    sets: Vec<ThemeSet>,
    /// What the window shows: the set, dark or light, the set's values. A change of the files that leaves it the
    /// same (the app's own choice coming back through the watch) does nothing.
    shown: Option<(String, bool, Vec<(String, String)>)>,
}

/// Keeps the window's look; dropped with the window.
pub struct AppTheme<C: ComponentHandle + 'static> {
    look: Rc<RefCell<Look>>,
    switcher: Rc<Switcher<C>>,
}

/// Where the window background is, window coordinates (the Windows 10 shadow margin left out).
pub fn frame_area<C>(component: &C) -> [f32; 4]
where
    C: ComponentHandle + 'static,
    for<'a> Theme<'a>: Global<'a, C>,
{
    let theme = component.global::<Theme>();
    let size = component.window().size().to_logical(component.window().scale_factor());
    let margin = if theme.get_own_corners() && !component.window().is_maximized() { theme.get_shadow_margin() } else { 0.0 };
    [margin, margin, size.width - margin * 2.0, size.height - margin * 2.0]
}

impl<C> AppTheme<C>
where
    C: ComponentHandle + 'static,
    for<'a> Theme<'a>: Global<'a, C>,
    for<'a> ThemeChoice<'a>: Global<'a, C>,
{
    /// Applies the look before the first frame and keeps it in step with the files for as long as the window lives.
    /// `own_set`: the app's own theme set (id, contents of its `.ini`), put into the ecosystem at start.
    pub fn install(window: &C, app: &'static str, own_set: Option<(&str, &str)>, mut app_values: Option<AppValues<C>>) -> Self {
        let theme = window.global::<Theme>();
        // Windows 10: the window draws its own rounded corners and shadow; Windows 11 does it itself.
        theme.set_own_corners(!crate::silentium::window::system_rounds_corners());
        theme.set_scale_factor(window.window().scale_factor());
        if let Some((id, text)) = own_set {
            let _ = theme_sets::register(id, text);
        }
        let mut look = Look {
            app,
            defaults: Styles::defaults(&theme),
            built_in: config::values(styles::BUILT_IN),
            styles_file: if cfg!(feature = "dev") { config::dev_file(STYLES_FILE) } else { user_theme::user_file() }.map(IniFile::new),
            fonts: Fonts::default(),
            user: Vec::new(),
            choices: Choices::read(),
            sets: theme_sets::list(styles::BUILT_IN),
            shown: None,
        };
        let mut app_file = app_values.as_ref().and_then(|(path, _)| config::dev_file(path)).filter(|_| cfg!(feature = "dev")).map(IniFile::new);
        look.check(window, None);
        if let (Some(file), Some((_, apply))) = (app_file.as_mut(), app_values.as_mut())
            && let Some(values) = file.changed()
        {
            apply(window, &values);
        }
        let look = Rc::new(RefCell::new(look));
        let switcher = theme_switch::connect(window, frame_area::<C>);
        let this = Self { look, switcher };
        this.connect(window);
        this.watch(window, app_file, app_values);
        this
    }

    /// The wave that the theme changes of the window run through (the app may start its own).
    #[allow(dead_code)]
    pub fn switcher(&self) -> &Rc<Switcher<C>> {
        &self.switcher
    }

    fn connect(&self, window: &C) {
        let choice = window.global::<ThemeChoice>();
        let pick = |look: Rc<RefCell<Look>>, switcher: Rc<Switcher<C>>, weak: slint::Weak<C>| {
            move |change: &dyn Fn(&Look, &mut Choices), x: f32, y: f32| {
                let Some(window) = weak.upgrade() else { return };
                let Ok(mut look) = look.try_borrow_mut() else { return };
                look.pick(&window, &switcher, change, x, y);
            }
        };
        let picker = pick(self.look.clone(), self.switcher.clone(), window.as_weak());
        let weak = window.as_weak();
        choice.on_theme_picked(move |id, x, y| {
            let Some(window) = weak.upgrade() else { return };
            let reset = window.global::<ThemeChoice>().get_reset_others();
            picker(
                &|look, choices| {
                    let (current, own, _) = look.effective();
                    choices.choose(look.app, Choice { id: id.to_string(), dark: current.dark }, own, reset && !own);
                },
                x,
                y,
            );
        });
        let picker = pick(self.look.clone(), self.switcher.clone(), window.as_weak());
        let weak = window.as_weak();
        choice.on_mode_picked(move |dark, x, y| {
            let Some(window) = weak.upgrade() else { return };
            let reset = window.global::<ThemeChoice>().get_reset_others();
            picker(
                &|look, choices| {
                    let (current, own, _) = look.effective();
                    choices.choose(look.app, Choice { id: current.id, dark }, own, reset && !own);
                },
                x,
                y,
            );
        });
        let picker = pick(self.look.clone(), self.switcher.clone(), window.as_weak());
        choice.on_own_toggled(move |own, x, y| {
            picker(
                &|look, choices| {
                    let (current, _, _) = look.effective();
                    if own {
                        // The theme stays as it is, now as the app's own.
                        choices.choose(look.app, current, true, false);
                    } else {
                        // Back to the ecosystem's theme.
                        choices.apps.retain(|(app, _)| app != look.app);
                    }
                },
                x,
                y,
            );
        });
    }

    fn watch(&self, window: &C, mut app_file: Option<IniFile>, mut app_values: Option<AppValues<C>>) {
        let mut folders = Vec::new();
        let app_path = app_values.as_ref().map(|(path, _)| *path);
        let look = self.look.borrow();
        let files = [&look.styles_file, &app_file].into_iter().flatten().filter_map(|file| file.path.parent().map(|p| p.to_path_buf()));
        let shared = theme_sets::choice_file().and_then(|file| file.parent().map(|p| p.to_path_buf()));
        for folder in files.chain(shared).chain(theme_sets::themes_folder()) {
            // A folder may not be there yet: made now, so it is watched from the start.
            let _ = fs::create_dir_all(&folder);
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        drop(look);
        let weak = window.as_weak();
        let look = self.look.clone();
        let switcher = self.switcher.clone();
        // The watch reports from its own thread; the check runs in the window's thread.
        CHECKS.with_borrow_mut(|checks| {
            checks.push(Box::new(move || {
                let Some(window) = weak.upgrade() else { return };
                if let Ok(mut look) = look.try_borrow_mut() {
                    if cfg!(feature = "dev") && look.styles_file.is_none() {
                        look.styles_file = config::dev_file(STYLES_FILE).map(IniFile::new);
                    }
                    look.check(&window, Some(&switcher));
                }
                if cfg!(feature = "dev") && app_file.is_none() {
                    app_file = app_path.and_then(config::dev_file).map(IniFile::new);
                }
                if let (Some(file), Some((_, apply))) = (app_file.as_mut(), app_values.as_mut())
                    && let Some(values) = file.changed()
                {
                    apply(&window, &values);
                }
            }));
        });
        crate::silentium::watch::folders(folders, run_checks);
        // The development files on a disk that was asleep: applied when it wakes.
        config::when_tree_wakes(move || {
            let files = [Some(STYLES_FILE), app_path].into_iter().flatten().filter_map(config::dev_file);
            crate::silentium::watch::folders(files.filter_map(|file| file.parent().map(|p| p.to_path_buf())).collect(), run_checks);
            run_checks();
        });
    }
}

fn run_checks() {
    let _ = slint::invoke_from_event_loop(|| CHECKS.with_borrow_mut(|checks| checks.iter_mut().for_each(|check| check())));
}

thread_local! {
    /// What to do in the window's thread when a theme file changes.
    static CHECKS: RefCell<Vec<Box<dyn FnMut()>>> = const { RefCell::new(Vec::new()) };
}
impl Look {
    /// `switcher`: the window is open, another theme comes with the wave.
    fn check<C>(&mut self, window: &C, switcher: Option<&Switcher<C>>)
    where
        C: ComponentHandle + 'static,
        for<'a> Theme<'a>: Global<'a, C>,
        for<'a> ThemeChoice<'a>: Global<'a, C>,
    {
        let mut styles_changed = false;
        if let Some(file) = self.styles_file.as_mut() {
            if let Some(values) = file.changed() {
                self.user = values;
                styles_changed = true;
            } else if !file.path.is_file() && !self.user.is_empty() {
                // Deleted: the built-in theme.
                *file = IniFile::new(file.path.clone());
                self.user.clear();
                styles_changed = true;
            }
        }
        self.choices = Choices::read();
        self.sets = theme_sets::list(styles::BUILT_IN);
        if styles_changed {
            self.shown = None;
        }
        let (choice, _, set) = self.effective();
        let wanted = (choice.id.clone(), choice.dark, set.values.clone());
        if self.shown.as_ref() != Some(&wanted) {
            let styles = self.styles_of(set);
            let family = self.family(&styles);
            let area = frame_area(window);
            // Edited values and a window nobody sees: without the wave.
            let wave = switcher.filter(|_| self.shown.is_some() && window.window().is_visible() && !window.window().is_minimized());
            let change = |theme: &Theme<'_>| {
                styles.apply(theme);
                theme.set_font_family(family);
                theme.set_dark(choice.dark);
            };
            match wave {
                Some(switcher) if switcher.busy() => {
                    // The theme still spreading has to settle first.
                    slint::Timer::single_shot(RETRY, run_checks);
                    return;
                }
                Some(switcher) => {
                    switcher.start(area[0] + area[2] / 2.0, area[1] + area[3] / 2.0, change);
                }
                None => change(&window.global::<Theme>()),
            }
            self.shown = Some(wanted);
        }
        self.update_page(window);
    }

    fn family(&mut self, styles: &Styles) -> SharedString {
        let font = if styles.font.is_empty() { fonts::BUILT_IN_FONT } else { styles.font.as_str() };
        let family = self.fonts.family(font).or_else(|| self.fonts.family(fonts::BUILT_IN_FONT));
        family.unwrap_or_default().into()
    }

    /// The set in effect for the app (the built-in one when the chosen set's app is gone) and whether it is the
    /// app's own choice.
    fn effective(&self) -> (Choice, bool, &ThemeSet) {
        let (mut choice, own) = self.choices.effective(self.app);
        let set = match self.sets.iter().find(|set| set.id == choice.id) {
            Some(set) => set,
            None => {
                choice.id = theme_sets::BUILT_IN_ID.to_string();
                &self.sets[0]
            }
        };
        (choice, own, set)
    }

    fn styles_of(&self, set: &ThemeSet) -> Styles {
        let styles = self.defaults.with(&self.built_in).with(&self.user);
        if set.id == theme_sets::BUILT_IN_ID { styles } else { styles.with(&set.values) }
    }

    /// The theme block of the settings: the sets, the one in effect, the apps with their own.
    fn update_page<C>(&self, window: &C)
    where
        C: ComponentHandle + 'static,
        for<'a> ThemeChoice<'a>: Global<'a, C>,
    {
        let state = window.global::<ThemeChoice>();
        let cards: Vec<ThemeCard> = self
            .sets
            .iter()
            .map(|set| {
                let styles = self.styles_of(set);
                ThemeCard {
                    id: set.id.as_str().into(),
                    name: set.name.as_str().into(),
                    light_bg: styles.light.bg,
                    light_surface: styles.light.surface,
                    light_text: styles.light.text,
                    light_accent: styles.light_accent.color,
                    dark_bg: styles.dark.bg,
                    dark_surface: styles.dark.surface,
                    dark_text: styles.dark.text,
                    dark_accent: styles.dark_accent.color,
                }
            })
            .collect();
        state.set_themes(ModelRc::new(VecModel::from(cards)));
        let (choice, own, _) = self.effective();
        state.set_theme_id(choice.id.as_str().into());
        state.set_own(own);
        let name = |id: &str| self.sets.iter().find(|set| set.id == id).map_or(id, |set| set.name.as_str()).to_string();
        let others: Vec<String> = self
            .choices
            .apps
            .iter()
            .filter(|(app, _)| app != self.app)
            .map(|(app, choice)| format!("{app} — {}, {}", name(&choice.id), if choice.dark { "тёмная" } else { "светлая" }))
            .collect();
        let text = if others.is_empty() { String::new() } else { format!("Своя тема:\n{}", others.join("\n")) };
        state.set_overrides(SharedString::from(text));
    }

    /// The app's new choice: written for the ecosystem (or as the app's own), shown with the wave from (x, y).
    fn pick<C>(&mut self, window: &C, switcher: &Switcher<C>, change: &dyn Fn(&Look, &mut Choices), x: f32, y: f32)
    where
        C: ComponentHandle + 'static,
        for<'a> Theme<'a>: Global<'a, C>,
        for<'a> ThemeChoice<'a>: Global<'a, C>,
    {
        if switcher.busy() {
            self.update_page(window);
            return;
        }
        // Another app may have changed the file meanwhile.
        let mut choices = Choices::read();
        change(self, &mut choices);
        self.choices = choices;
        let (choice, _, set) = self.effective();
        let wanted = (choice.id.clone(), choice.dark, set.values.clone());
        if self.shown.as_ref() != Some(&wanted) {
            let styles = self.styles_of(set);
            let family = self.family(&styles);
            switcher.start(x, y, |theme| {
                styles.apply(theme);
                theme.set_font_family(family);
                theme.set_dark(choice.dark);
            });
            self.shown = Some(wanted);
        }
        let _ = self.choices.write();
        self.update_page(window);
    }
}
