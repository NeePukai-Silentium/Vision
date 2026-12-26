//! Writing the edit to a file: a copy next to the original, or in its place.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::color::{Grade, Look};
use crate::compress::megabytes;
use crate::folder::{file_name, is_video};
use crate::player::{Opening, Player, when_free};
use crate::video::compress::{Options, Span, Work};
use crate::video::{Export, Media, Paint, Tools};
use crate::{MainWindow, clock, leave, recycle, silentium, task, toast};

/// Stops the file that is being written.
static CANCEL: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);
/// Held while a file is written or takes its place.
static WRITING: Mutex<()> = Mutex::new(());

/// The user gave up the file that is being written.
pub fn cancel() {
    if let Some(cancel) = CANCEL.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        cancel.store(true, Ordering::Relaxed);
    }
}

/// Vision is closing: stops the file that is being written, if any, and waits until nothing of it is left on the disk.
pub fn stop() {
    cancel();
    drop(WRITING.lock());
}

/// The bitrate that keeps the look of the source: a little over its own, for it is encoded once more.
fn bitrate(media: &Media) -> u32 {
    let pixels = f64::from(media.width) * f64::from(media.height);
    let own = media.bytes as f64 * 8.0 / media.duration.max(0.1) / 1000.0 * 1.25;
    // More than this adds nothing to the picture.
    let most = pixels * Tools::frame_rate(*media) * 0.3 / 1000.0;
    own.min(most).clamp(1_000.0, 80_000.0) as u32
}

/// The edit as it is written: the pieces of the original, their colors, and how it is pressed.
struct Job {
    tools: Tools,
    original: PathBuf,
    media: Media,
    clips: Vec<(u64, u64)>,
    recut: bool,
    look: Look,
    press: Option<Options>,
    format: Export,
    window: slint::Weak<MainWindow>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    fn of(player: &Player, format: Export) -> Option<Self> {
        Some(Self {
            tools: player.tools.clone()?,
            original: player.path.clone(),
            media: player.media?,
            clips: player.edit.parts(),
            recut: player.edit.recut(),
            look: player.edit.look,
            press: player.edit.press.on.then_some(player.edit.press.options),
            format,
            window: player.ui.clone(),
            cancel: Arc::default(),
        })
    }

    /// From now on it is the file being written: the tools of the edit wait for it.
    fn start(&self, player: &Rc<RefCell<Player>>, window: &MainWindow) {
        *CANCEL.lock().unwrap_or_else(PoisonError::into_inner) = Some(self.cancel.clone());
        window.set_progress(0.0);
        window.set_exporting(true);
        window.set_tools_locked(true);
        window.set_renaming(false);
        window.set_menu_open(false);
        let mut player = player.borrow_mut();
        player.edit.save_started();
        window.set_unsaved(player.edit.unsaved());
    }

    /// Writes the file `part`, with what it needs meanwhile in the folder `beside`.
    fn export(&self, part: &Path, beside: &Path) -> io::Result<()> {
        let (media, format) = (&self.media, self.format);
        let see_through = matches!(format, Export::Gif | Export::Webp);
        let filters = Grade::new(&self.look).map(|grade| grade.filters(beside, media, see_through)).transpose()?;
        let paint = filters.as_deref().map(|filters| Paint { filters, folder: beside });
        let told = std::cell::Cell::new(Instant::now());
        let progress = |value: f32| {
            if told.get().elapsed() > Duration::from_millis(200) {
                told.set(Instant::now());
                let _ = self.window.upgrade_in_event_loop(move |window| window.set_progress(value));
            }
        };
        if let Some(options) = self.press {
            let clips = if self.recut { &self.clips[..] } else { &[] };
            let work = Work { source: &self.original, media, clips, span: Span::WHOLE, paint, options, container: format };
            return self.tools.compress(&work, part, &progress, &self.cancel).map(drop);
        }
        self.tools.export_painted(&self.original, part, &self.clips, format, media.audio, bitrate(media), paint, &progress, &self.cancel)
    }
}

/// Writes the edit into a folder of its own next to `beside`; `use_it` takes the finished file from there.
fn write<T>(job: &Job, beside: &Path, use_it: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let parent = beside.parent().ok_or_else(|| io::Error::other("У файла нет папки"))?;
    let temp = parent.join(format!(".vision-export-{}", std::process::id()));
    std::fs::create_dir(&temp)?;
    let part = temp.join("clip").with_extension(job.format.extension());
    let result = job.export(&part, &temp).and_then(|()| use_it(&part));
    // Only an empty folder or our own unfinished file is thrown away: never a finished one that found no place.
    if result.is_ok() || !part.exists() {
        let _ = std::fs::remove_dir_all(&temp);
    }
    result
}

/// The name offered for the copy when the user gave none: «Имя (изм.)», then «(изм. 2)»… — one that is free next to the
/// original with every extension we write.
pub fn made_up_name(original: &Path) -> String {
    let stem = original.file_stem().unwrap_or_default().to_string_lossy();
    let folder = original.parent().unwrap_or(Path::new("."));
    (1..)
        .map(|n| if n == 1 { format!("{stem} (изм.)") } else { format!("{stem} (изм. {n})") })
        .find(|name| !["mp4", "webm", "gif", "webp"].iter().any(|extension| folder.join(format!("{name}.{extension}")).exists()))
        .unwrap_or_default()
}

/// «Имя 12-34.png» next to the video (a number added if it is taken).
pub fn snapshot_path(original: &Path, at: f64) -> PathBuf {
    let stem = original.file_stem().unwrap_or_default().to_string_lossy();
    let folder = original.parent().unwrap_or(Path::new("."));
    let time = clock(at).replace(':', "-");
    (1..)
        .map(|n| folder.join(if n == 1 { format!("{stem} {time}.png") } else { format!("{stem} {time} ({n}).png") }))
        .find(|path| !path.exists())
        .unwrap_or_default()
}

/// Where the copy goes for the file chosen in the dialog, and whether it takes the place of one there. Windows has
/// asked about replacing exactly the chosen name: under another extension the file there was not agreed on.
fn target_of(chosen: PathBuf, original: &Path, extension: &str) -> Result<(PathBuf, bool), String> {
    let as_chosen = chosen.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension));
    let target = if as_chosen {
        chosen
    } else if is_video(&chosen) {
        chosen.with_extension(extension)
    } else {
        // What stands after the dot is a part of the name: «Отпуск 2.0».
        chosen.with_file_name(format!("{}.{extension}", file_name(&chosen)))
    };
    if !target.exists() {
        return Ok((target, false));
    }
    if matches!((target.canonicalize(), original.canonicalize()), (Ok(a), Ok(b)) if a == b) {
        return Err("Это само открытое видео. Для него есть «Перезаписать оригинал»".into());
    }
    if !as_chosen {
        return Err(format!("«{}» уже есть. Выберите другое имя", file_name(&target)));
    }
    Ok((target, true))
}

/// What a failed file is told of with.
fn trouble(error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::Interrupted { "Сохранение отменено".into() } else { format!("Не удалось сохранить: {error}") }
}

/// The format of a copy nobody chose one for: of the codec when the file is pressed, otherwise as the original.
pub fn own_format(player: &Player) -> Export {
    if player.edit.press.on { player.edit.press.options.codec.container() } else { Export::of(&player.path).unwrap_or(Export::Mp4) }
}

/// Asks where to and writes a copy there. A file the user agreed to replace goes to the Recycle Bin. `false`: nothing is
/// written, the user changed his mind or it can't be.
pub fn copy(player: &Rc<RefCell<Player>>, format: Option<Export>) -> bool {
    let Some(window) = player.borrow().ui.upgrade() else { return false };
    if !Player::has_tools(player) {
        return false;
    }
    let format = format.unwrap_or_else(|| own_format(&player.borrow()));
    let Some(job) = Job::of(&player.borrow(), format) else { return false };
    let extension = format.extension();
    let name = Some(player.borrow().edit.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| made_up_name(&job.original));
    let suggested = job.original.with_file_name(format!("{name}.{extension}"));
    let destination = match silentium::file_dialog::save_as(slint::ComponentHandle::window(&window), &suggested) {
        Ok(Some(destination)) => destination,
        Ok(None) => return false,
        Err(error) => {
            toast(&window, format!("Не удалось открыть окно сохранения: {error}"), true);
            return false;
        }
    };
    let (target, replaces) = match target_of(destination, &job.original, extension) {
        Ok(answer) => answer,
        Err(reason) => {
            toast(&window, reason, true);
            return false;
        }
    };
    job.start(player, &window);
    let (owner, generation, name) = (Rc::downgrade(player), player.borrow().generation, file_name(&target));
    let copy = target.clone();
    task::run(
        move || {
            if replaces && target.exists() {
                // A file in use can't be replaced: say so now and not after all the work.
                free(&target)?;
            }
            write(&job, &target, |part| {
                let replacing = replaces && target.exists();
                let published = if replacing { replace(part, &target) } else { silentium::files::publish_new(part, &target) };
                // Nothing was lost, so the copy is easy to make again. Only when the old file is already in the Recycle
                // Bin does the new one stay, where the message says.
                if published.is_err() && (!replacing || target.exists()) {
                    let _ = std::fs::remove_file(part);
                }
                published.map(|()| std::fs::metadata(&target).map_or(0, |data| data.len()))
            })
        },
        move |result| {
            let Some(player) = owner.upgrade() else { return };
            let Some(window) = player.borrow().ui.upgrade() else { return };
            finished(&window);
            let ok = matches!(result, Some(Ok(_)));
            match result {
                Some(Ok(bytes)) => toast(&window, format!("Копия сохранена: {name} · {}", megabytes(bytes)), false),
                Some(Err(error)) => toast(&window, trouble(&error), error.kind() != io::ErrorKind::Interrupted),
                None => toast(&window, "Не удалось сохранить: запись оборвалась", true),
            }
            // The copy takes the place of the video it was made from.
            if leave::written(&player, generation, ok) && ok {
                player.borrow_mut().resume.forget(&copy);
                Player::open(&player, copy, false, Opening::Saved);
            }
        },
    );
    true
}

fn finished(window: &MainWindow) {
    window.set_exporting(false);
    window.set_tools_locked(false);
    window.set_progress(-1.0);
}

/// The format the original is written in again, or why it can't be.
pub fn overwritable(player: &Player) -> Result<Export, String> {
    let kind = player.format();
    let format = Export::of(&player.path).ok_or_else(|| format!("Формат {kind} Vision не записывает: сохраните копию"))?;
    let codec = player.edit.press.options.codec;
    if player.edit.press.on && !codec.fits(format) {
        return Err(format!("В {kind} нельзя записать {}: выберите другой кодек или сохраните копию", codec.short()));
    }
    Ok(format)
}

/// The question before the original is replaced, or why it can't be.
pub fn overwrite_question(player: &Player) -> Result<String, String> {
    let name = file_name(&player.path);
    if !player.edit.changed() {
        return Err("Изменений нет: перезаписывать нечего".into());
    }
    overwritable(player)?;
    Ok(format!("«{name}» заменится смонтированным видео. Прежний файл отправится в Корзину."))
}

/// Waits a little until nothing holds the file.
fn free(path: &Path) -> io::Result<()> {
    when_free(|| std::fs::OpenOptions::new().write(true).open(path).map(drop)).map_err(|error| match error.raw_os_error() {
        Some(32 | 33) => io::Error::other(format!("«{}» занят другой программой", file_name(path))),
        _ => error,
    })
}

/// Puts the finished `part` in the place of `original`, which goes to the Recycle Bin with its dates left on the new one.
fn replace(part: &Path, original: &Path) -> io::Result<()> {
    let dates = recycle::dates(original).ok();
    free(original)?;
    recycle::to_recycle_bin(original)?;
    if let Err(error) = silentium::files::publish_new(part, original) {
        return Err(io::Error::other(format!("{error}. Прежний файл — в Корзине, новый — «{}»", part.display())));
    }
    if let Some(dates) = dates {
        let _ = recycle::restore_dates(original, dates, false);
    }
    Ok(())
}

/// Writes the edit in the place of the original and opens it again. `false`: it can't be written.
pub fn overwrite(player: &Rc<RefCell<Player>>) -> bool {
    let Some(window) = player.borrow().ui.upgrade() else { return false };
    if !Player::has_tools(player) {
        return false;
    }
    let original = player.borrow().path.clone();
    let format = match overwritable(&player.borrow()) {
        Ok(format) => format,
        Err(reason) => {
            toast(&window, reason, true);
            return false;
        }
    };
    let Some(job) = Job::of(&player.borrow(), format) else { return false };
    job.start(player, &window);
    let generation = player.borrow().generation;
    let owner = Rc::downgrade(player);
    let source = original.clone();
    task::run(
        // The file is written while the video still plays; only the exchange needs it free.
        move || write(&job, &source, |part| {
            let ready = part.with_file_name("ready").with_extension(format.extension());
            std::fs::rename(part, &ready)?;
            let kept = source.with_file_name(format!(".vision-new-{}.{}", std::process::id(), format.extension()));
            silentium::files::publish_new(&ready, &kept)?;
            Ok(kept)
        }),
        move |result| {
            let Some(player) = owner.upgrade() else { return };
            let finish = move |player: &Rc<RefCell<Player>>, message: String, failed: bool| {
                if let Some(window) = player.borrow().ui.upgrade() {
                    finished(&window);
                    toast(&window, message, failed);
                }
                if failed {
                    leave::written(player, generation, false);
                }
            };
            let part = match result {
                Some(Ok(part)) => part,
                Some(Err(error)) => return finish(&player, trouble(&error), true),
                None => return finish(&player, "Не удалось сохранить: запись оборвалась".into(), true),
            };
            let open_now = player.borrow().path == original;
            let target = original.clone();
            let swap = move || {
                let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
                let result = replace(&part, &target);
                // The original is still in its place: the new file is of no use.
                if result.is_err() && target.exists() {
                    let _ = std::fs::remove_file(&part);
                }
                result
            };
            let done = move |player: &Rc<RefCell<Player>>, result: io::Result<()>| {
                let ok = result.is_ok();
                match result {
                    Ok(()) => finish(player, format!("Сохранено: {}", file_name(&original)), false),
                    Err(error) => finish(player, format!("Не удалось перезаписать: {error}"), true),
                }
                if ok && player.borrow().path == original {
                    // The place in the video that was there means nothing in this one.
                    player.borrow_mut().file_replaced();
                    if !leave::replaced(player) {
                        Player::open(player, original.clone(), false, Opening::Saved);
                    }
                    return false;
                }
                if ok {
                    leave::written(player, generation, true);
                }
                original.exists()
            };
            // Another video may be open by now: then nothing here holds the file.
            if open_now {
                Player::with_file_free(&player, move |_| swap(), done);
            } else {
                let owner = Rc::downgrade(&player);
                task::run(swap, move |result| {
                    if let (Some(result), Some(player)) = (result, owner.upgrade()) {
                        done(&player, result);
                    }
                });
            }
        },
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_replaces_only_what_windows_asked_about_and_never_the_open_video() {
        let folder = std::env::temp_dir().join(format!("vision-copy-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (original, other) = (folder.join("clip.mp4"), folder.join("other.mp4"));
        std::fs::write(&original, b"1").unwrap();
        std::fs::write(&other, b"2").unwrap();

        assert_eq!(target_of(folder.join("new.mp4"), &original, "mp4"), Ok((folder.join("new.mp4"), false)));
        assert_eq!(target_of(folder.join("new"), &original, "mp4"), Ok((folder.join("new.mp4"), false)));
        assert_eq!(target_of(folder.join("Отпуск 2.0"), &original, "mp4"), Ok((folder.join("Отпуск 2.0.mp4"), false)));
        assert_eq!(target_of(folder.join("new.mkv"), &original, "mp4"), Ok((folder.join("new.mp4"), false)));
        assert_eq!(target_of(other.clone(), &original, "mp4"), Ok((other.clone(), true)));
        // Windows asked about «other.mkv» at most, not about «other.mp4».
        assert!(target_of(folder.join("other.mkv"), &original, "mp4").is_err());
        assert!(target_of(folder.join("CLIP.mp4"), &original, "mp4").is_err());
        assert_eq!(std::fs::read(&original).unwrap(), b"1");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_file_in_use_is_told_of_and_stays() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = std::env::temp_dir().join(format!("vision-busy-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (old, new) = (folder.join("old.mp4"), folder.join("new.mp4"));
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&old).unwrap();
        assert_eq!(free(&old).unwrap_err().to_string(), "«old.mp4» занят другой программой");
        assert!(replace(&new, &old).is_err());
        drop(held);
        assert!(free(&old).is_ok());
        assert_eq!((std::fs::read(&old).unwrap(), std::fs::read(&new).unwrap()), (b"old".to_vec(), b"new".to_vec()));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
