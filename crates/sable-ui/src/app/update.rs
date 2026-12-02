//! Core message update loop, detail loading, commands, and global settings edits.

use std::time::{Duration, Instant};

use iced::Task;
use sable_ipc::{GameDetail, Request, Response, RuntimeInstall};

use crate::daemon;
use crate::focus::Zone;
use crate::inspector::{self, Edit};
use crate::model::{Filter, Section};
use crate::panels::{self, ArtworkPickerState, InspectorState, WizardMsg};

use super::events::on_event;
use super::input::{on_key, on_pad};
use super::{
    AchievementFilter, App, Command, DetailTab, GlobalEdit, Message, Mode, ack_task, client_slug,
    err, hash_path, hero_source, import_task, launch_task, load_artwork, load_detail_for,
    load_section_data, patch_global_task, request_games_refresh, reset_grid_scroll, sync_deck_hero,
};

fn apply_detail(app: &mut App, detail: Box<GameDetail>) -> Task<Message> {
    if app
        .detail
        .as_ref()
        .is_none_or(|d| d.game.id != detail.game.id)
    {
        app.tab = DetailTab::Overview;
        app.achievement_filter = AchievementFilter::All;
        app.target = None;
        app.detail_scrolled = false;
        app.hero = None;
        app.log_filter.clear();
        app.hover.clear();
        app.inspector = InspectorState::default();
        app.artwork = ArtworkPickerState::default();
    }
    for s in detail.sessions.iter().filter(|s| !s.state.is_terminal()) {
        app.sessions.insert(s.id, s.clone());
    }
    let art = hero_source(&detail);
    app.detail = Some(detail);
    match art {
        Some((key, path, crisp))
            if app
                .hero
                .as_ref()
                .is_none_or(|h| h.key != key || h.crisp != crisp) =>
        {
            Task::perform(load_artwork(key, path, crisp), |(k, a)| Message::Hero(k, a))
        }
        Some(_) => Task::none(),
        None => {
            app.hero = None;
            Task::none()
        }
    }
}

pub fn update(app: &mut App, message: Message) -> Task<Message> {
    use Message::*;
    match message {
        Link(daemon::Link::Connected(c)) => {
            app.client = Some(c.clone());
            app.connection_error = None;
            app.progress.clear();
            app.games_refreshing = false;
            app.games_dirty = false;
            let s = c.clone();
            let mut tasks = vec![
                request_games_refresh(app, c),
                Task::perform(async move { s.status().await.map_err(err) }, Status),
            ];
            let sec_task = load_section_data(app, app.section);
            tasks.push(sec_task);
            return Task::batch(tasks);
        }
        Link(daemon::Link::Disconnected(reason)) => {
            app.client = None;
            app.connection_error = Some(reason);
            app.progress.clear();
            app.games_refreshing = false;
            app.games_dirty = false;
        }
        Link(daemon::Link::Event(event)) => return on_event(app, *event),
        Games(Ok(games)) => {
            app.games_refreshing = false;
            app.games_loaded = true;
            app.games = games;
            app.refilter();
            app.rebuild_palette_items();
            let mut tasks = vec![sync_deck_hero(app)];
            if app.games_dirty {
                app.games_dirty = false;
                if let Some(c) = app.client.clone() {
                    tasks.push(request_games_refresh(app, c));
                }
            }
            if let Some(plan) = app.capture.as_mut()
                && !plan.scheduled
            {
                plan.scheduled = true;
                let open_slug = plan.open.clone();
                tasks.push(Task::perform(
                    tokio::time::sleep(Duration::from_secs(4)),
                    |()| Capture,
                ));
                if let (Some(slug), Some(c)) = (open_slug, app.client.clone()) {
                    tasks.push(load_detail_for(app, c, slug));
                }
                return Task::batch(tasks);
            }
            if let Some(detail_id) = app.detail.as_ref().map(|d| d.game.id) {
                if let Some(slug) = app
                    .games
                    .iter()
                    .find(|g| g.id == detail_id)
                    .map(|g| g.slug.clone())
                {
                    if let Some(c) = app.client.clone() {
                        tasks.push(load_detail_for(app, c, slug));
                    }
                } else {
                    app.detail_seq = app.detail_seq.wrapping_add(1);
                    app.detail = None;
                    app.hero = None;
                    app.inspector.open = false;
                    app.inspector.uninstall = None;
                    app.artwork.open = false;
                    app.hover.clear();
                    app.zone = Zone::Grid(app.focus);
                }
            }
            return Task::batch(tasks);
        }
        Games(Err(e)) => {
            app.games_refreshing = false;
            app.games_dirty = false;
            app.notice = Some((e, true));
        }
        Status(Ok(st)) => app.sessions = st.sessions.into_iter().map(|s| (s.id, s)).collect(),
        Detail(Err(e)) | Status(Err(e)) | Logs(_, Err(e)) | Done(Err(e)) => {
            app.notice = Some((e, true));
        }
        Detail(Ok(detail)) => return apply_detail(app, detail),
        DetailLoaded(seq, res) => {
            if seq != app.detail_seq {
                return Task::none();
            }
            match res {
                Ok(detail) => return apply_detail(app, detail),
                Err(e) => app.notice = Some((e, true)),
            }
        }
        Hero(key, art) => {
            if app
                .detail
                .as_ref()
                .and_then(|d| hero_source(d))
                .is_some_and(|(k, _, _)| k == key)
            {
                app.hero = art;
            }
        }
        DeckHero(key, art) => {
            if app
                .focused_game()
                .and_then(|g| g.cover.as_ref())
                .is_some_and(|c| hash_path(c.path.as_str()) == key)
            {
                app.deck_hero = art;
            }
        }
        Logs(session, Ok(lines)) => {
            let buf = app.logs.entry(session).or_default();
            buf.clear();
            buf.extend(lines);
        }
        Done(Ok(text)) if !text.is_empty() => app.notice = Some((text, false)),
        Done(Ok(_)) => {}
        DismissNotice => app.notice = None,
        Section(sec) => {
            app.detail_seq = app.detail_seq.wrapping_add(1);
            app.section = sec;
            if sec != self::Section::Library {
                app.mode = self::Mode::Grid;
            }
            app.detail = None;
            app.hero = None;
            app.inspector.open = false;
            app.artwork.open = false;
            app.hover.clear();
            return load_section_data(app, sec);
        }
        Filter(filter) => {
            app.detail_seq = app.detail_seq.wrapping_add(1);
            app.section = self::Section::Library;
            app.filter = filter;
            app.detail = None;
            app.hero = None;
            app.inspector.open = false;
            app.inspector.uninstall = None;
            app.artwork.open = false;
            app.hover.clear();
            app.grid_offset = 0.0;
            app.refilter();
            return Task::batch([reset_grid_scroll(), sync_deck_hero(app)]);
        }
        ResetFilters => {
            app.detail_seq = app.detail_seq.wrapping_add(1);
            app.section = self::Section::Library;
            app.filter = self::Filter::default();
            app.query.clear();
            app.detail = None;
            app.hero = None;
            app.inspector.open = false;
            app.inspector.uninstall = None;
            app.artwork.open = false;
            app.hover.clear();
            app.grid_offset = 0.0;
            app.refilter();
            return Task::batch([reset_grid_scroll(), sync_deck_hero(app)]);
        }
        Query(q) => {
            app.query = q;
            app.grid_offset = 0.0;
            app.refilter();
            return Task::batch([reset_grid_scroll(), sync_deck_hero(app)]);
        }
        ClearQuery => {
            app.query.clear();
            app.grid_offset = 0.0;
            app.refilter();
            return Task::batch([reset_grid_scroll(), sync_deck_hero(app)]);
        }
        Sort(sort) => {
            app.sort = sort;
            app.grid_offset = 0.0;
            app.refilter();
            return Task::batch([reset_grid_scroll(), sync_deck_hero(app)]);
        }
        Mode(mode) => {
            app.mode = mode;
            app.grid_offset = 0.0;
            app.hover.clear();
            if mode == self::Mode::Deck {
                app.section = self::Section::Library;
                app.query.clear();
                app.refilter();
            }
            return Task::batch([reset_grid_scroll(), sync_deck_hero(app)]);
        }
        Open(slug) => {
            if let Some(c) = app.client.clone() {
                return load_detail_for(app, c, slug);
            }
        }
        Back => {
            app.detail_seq = app.detail_seq.wrapping_add(1);
            (app.detail, app.hero) = (None, None);
            app.inspector.open = false;
            app.artwork.open = false;
            app.hover.clear();
            app.zone = Zone::Grid(app.focus);
            return sync_deck_hero(app);
        }
        Play => {
            if let Some((c, slug)) = client_slug(app) {
                return launch_task(c, slug, app.target.clone());
            }
        }
        Stop => {
            if let Some((c, game)) = client_slug(app) {
                return ack_task(c, Request::Stop { game }, "");
            }
        }
        LaunchGame(slug) => {
            if let Some(c) = app.client.clone() {
                return launch_task(c, slug, None);
            }
        }
        StopGame(game) => {
            if let Some(c) = app.client.clone() {
                return ack_task(c, Request::Stop { game }, "");
            }
        }
        StoreInstall(game) => {
            if let Some(c) = app.client.clone() {
                return Task::perform(
                    async move {
                        match c.call(Request::StoreInstall { game }).await {
                            Ok(Response::Task(_)) => Ok("Store install started".to_string()),
                            Ok(other) => Err(format!("unexpected response: {other:?}")),
                            Err(e) => Err(err(e)),
                        }
                    },
                    Done,
                );
            }
        }
        ToggleFavorite => {
            if let (Some(c), Some(d)) = (app.client.clone(), &app.detail) {
                let req = Request::SetFavorite {
                    game: d.game.slug.clone(),
                    favorite: !d.game.favorite,
                };
                return ack_task(c, req, "");
            }
        }
        Tab(tab) => {
            app.tab = tab;
            if tab == DetailTab::Logs
                && let Some(c) = app.client.clone()
                && let Some(s) = app.log_session()
            {
                let (slug, id) = (s.game_slug.clone(), s.id);
                return Task::perform(
                    async move { c.logs(slug, Some(id), 2000).await.map_err(err) },
                    move |r| Logs(id, r),
                );
            }
        }
        AchievementFilter(f) => app.achievement_filter = f,
        SyncAchievements(game) => {
            if let Some(c) = app.client.clone() {
                let target = game.clone();
                return Task::perform(
                    async move { c.sync_achievements(game).await.map_err(err) },
                    move |r| SyncAchievementsDone(target, r),
                );
            }
        }
        SyncAchievementsDone(game, Ok(())) => {
            app.notice = Some(("Synced achievements".into(), false));
            if let Some(slug) = game
                && app.detail.as_ref().is_some_and(|d| d.game.slug == slug)
                && let Some(c) = app.client.clone()
            {
                return load_detail_for(app, c, slug);
            }
        }
        SyncAchievementsDone(_, Err(e)) => app.notice = Some((e, true)),
        RefreshMetadata(game) => {
            if let Some(c) = app.client.clone() {
                let target = game.clone();
                return Task::perform(
                    async move { c.refresh_metadata(game).await.map_err(err) },
                    move |r| RefreshMetadataDone(target, r),
                );
            }
        }
        RefreshMetadataDone(game, Ok(())) => {
            app.notice = Some(("Refreshed metadata".into(), false));
            if let Some(slug) = game
                && app.detail.as_ref().is_some_and(|d| d.game.slug == slug)
                && let Some(c) = app.client.clone()
            {
                return load_detail_for(app, c, slug);
            }
        }
        RefreshMetadataDone(_, Err(e)) => app.notice = Some((e, true)),
        RefreshMedia(game) => {
            if let Some(c) = app.client.clone() {
                return ack_task(c, Request::RefreshMedia { game }, "Refreshing artwork");
            }
        }
        RestoreSnapshot(snapshot) => {
            if let Some(c) = app.client.clone() {
                return ack_task(
                    c,
                    Request::RestoreSnapshot { snapshot },
                    "Save snapshot restored",
                );
            }
        }
        Target(name) => app.target = Some(name),
        GridScrolled(vp) => {
            (app.grid_offset, app.grid_height) = (vp.absolute_offset().y, vp.bounds().height)
        }
        DetailScrolled(vp) => {
            app.detail_scrolled = vp.absolute_offset().y > crate::view::HERO_HEIGHT - 64.0
        }
        PaletteOpen => {
            app.palette.open = true;
            app.palette.query.clear();
            app.rank_palette();
            return iced::widget::operation::focus(crate::view::PALETTE_INPUT.clone());
        }
        PaletteClose => app.palette.open = false,
        PaletteQuery(q) => {
            app.palette.query = q;
            app.rank_palette();
        }
        PaletteRun(index) => {
            app.palette.open = false;
            if let Some(item) = app.palette_items.get(index).cloned() {
                return run_command(app, item.command);
            }
        }
        LogFilter(f) => app.log_filter = f,
        ToggleFixme(hide) => app.hide_fixme = hide,
        Key(event) => return on_key(app, event),
        Inspector(msg) => return panels::update_inspector(app, msg),
        Artwork(msg) => return panels::update_artwork(app, msg),
        Wizard(msg) => return panels::update_wizard(app, msg),
        Pad(pad) => return on_pad(app, pad),
        Hover(game, on) => {
            let now = Instant::now();
            app.instant = now;
            app.hover
                .entry(game)
                .or_insert_with(|| {
                    iced::Animation::new(false)
                        .duration(Duration::from_millis(160))
                        .easing(iced::animation::Easing::EaseOutCubic)
                })
                .go_mut(on, now);
            app.hover.retain(|_, a| a.is_animating(now) || a.value());
        }
        Frame(at) => app.instant = at,
        Resized(size) => {
            app.window = size;
            if app.grid_offset == 0.0 {
                app.grid_height = (size.height - 120.0).max(200.0);
            }
        }
        WindowFocused(focused) => app.window_focused = focused,
        Tick => app.now = sable_core::time::unix_now(),
        ServicesLoaded(Ok(list)) => {
            app.services_loading = false;
            app.services = list;
        }
        ServicesLoaded(Err(e)) => {
            app.services_loading = false;
            app.notice = Some((e, true));
        }
        ImportSource(src) => {
            if let Some(c) = app.client.clone() {
                return import_task(c, src, None);
            }
        }
        ImportAll => {
            if let Some(c) = app.client.clone() {
                return Task::perform(
                    async move {
                        c.import(vec![
                            sable_ipc::ImportSource::Steam,
                            sable_ipc::ImportSource::Lutris,
                            sable_ipc::ImportSource::Heroic,
                        ])
                        .await
                        .map_err(err)
                    },
                    |res| Imported(None, res),
                );
            }
        }
        Imported(token, Ok(summary)) => {
            if token.is_some() && app.wizard.import_token == token {
                app.wizard.import_token = None;
                app.wizard.progress = None;
                if app.wizard.open {
                    app.wizard.open = false;
                    app.wizard.error = None;
                }
            }
            app.notice = Some((
                format!(
                    "Imported: {} added, {} updated",
                    summary.added.len(),
                    summary.updated
                ),
                false,
            ));
            if let Some(c) = app.client.clone() {
                return request_games_refresh(app, c);
            }
        }
        Imported(token, Err(e)) => {
            if token.is_some() && app.wizard.import_token == token {
                app.wizard.import_token = None;
                app.wizard.progress = None;
                if app.wizard.open {
                    app.wizard.error = Some(e.clone());
                }
            }
            app.notice = Some((e, true));
        }
        ServiceLoginOpen(id) => {
            app.service_auth_open = Some(id);
            app.service_auth_input.clear();
            app.service_auth_submitting = false;
            app.service_auth_error = None;
        }
        ServiceLoginCancel => {
            app.service_auth_open = None;
            app.service_auth_input.clear();
            app.service_auth_submitting = false;
            app.service_auth_error = None;
        }
        ServiceLoginInput(v) => {
            app.service_auth_input = v;
            app.service_auth_error = None;
        }
        ServiceLoginSubmit(store) => {
            if app.service_auth_submitting {
                return Task::none();
            }
            let needs_code = app
                .services
                .iter()
                .find(|s| s.id == store)
                .is_none_or(|s| s.login_url.is_some());
            let code = app.service_auth_input.trim().to_string();
            if needs_code && code.is_empty() {
                let msg = "Enter the code or API key first".to_string();
                app.service_auth_error = Some(msg.clone());
                app.notice = Some((msg, true));
                return Task::none();
            }
            if let Some(c) = app.client.clone() {
                app.service_auth_submitting = true;
                app.service_auth_error = None;
                let store_id = store.clone();
                return Task::perform(
                    async move {
                        c.ack(Request::StoreLogin { store, code })
                            .await
                            .map_err(err)?;
                        c.list_services().await.map_err(err)
                    },
                    move |r| ServiceLoginDone(store_id, r),
                );
            }
        }
        ServiceLoginDone(store, Ok(list)) => {
            app.service_auth_submitting = false;
            app.service_auth_error = None;
            if app.service_auth_open.as_deref() == Some(store.as_str()) {
                app.service_auth_open = None;
                app.service_auth_input.clear();
            }
            app.services_loading = false;
            app.services = list;
        }
        ServiceLoginDone(store, Err(e)) => {
            app.service_auth_submitting = false;
            if app.service_auth_open.as_deref() == Some(store.as_str()) {
                app.service_auth_error = Some(e.clone());
            }
            app.notice = Some((e, true));
        }
        ServiceSync(store) => {
            if let Some(c) = app.client.clone() {
                return Task::perform(
                    async move {
                        match c.call(Request::StoreSync { store }).await {
                            Ok(Response::Imported(summary)) => Ok(summary),
                            Ok(other) => Err(format!("unexpected response: {other:?}")),
                            Err(e) => Err(err(e)),
                        }
                    },
                    ServiceSynced,
                );
            }
        }
        ServiceSynced(Ok(summary)) => {
            app.notice = Some((
                format!(
                    "Synced: {} added, {} updated",
                    summary.added.len(),
                    summary.updated
                ),
                false,
            ));
            if let Some(c) = app.client.clone() {
                return request_games_refresh(app, c);
            }
        }
        ServiceSynced(Err(e)) => app.notice = Some((e, true)),
        ServiceLogout(service) => {
            if let Some(c) = app.client.clone() {
                return Task::perform(
                    async move {
                        c.service_logout(service).await.map_err(err)?;
                        c.list_services().await.map_err(err)
                    },
                    ServicesLoaded,
                );
            }
        }
        OpenExternalUrl(url) => {
            return Task::perform(
                async move {
                    let portal_ok = match url.parse() {
                        Ok(parsed) => ashpd::desktop::open_uri::OpenFileRequest::default()
                            .send_uri(&parsed)
                            .await
                            .is_ok(),
                        Err(_) => false,
                    };
                    if !portal_ok {
                        let _ = tokio::process::Command::new("xdg-open")
                            .arg(&url)
                            .status()
                            .await;
                    }
                },
                |()| Done(Ok(String::new())),
            );
        }
        RuntimesLoaded(Ok((rt, em))) => {
            app.runtimes_loading = false;
            app.runtimes = rt;
            app.emulators = em;
        }
        RuntimesLoaded(Err(e)) => {
            app.runtimes_loading = false;
            app.notice = Some((e, true));
        }
        InstallGeProton => {
            if let Some(c) = app.client.clone() {
                return Task::perform(
                    async move {
                        c.install_runtime(RuntimeInstall::GeProton { tag: None })
                            .await
                            .map_err(err)
                    },
                    |r| Done(r.map(|_| "Installing GE-Proton".into())),
                );
            }
        }
        InstallUmu => {
            if let Some(c) = app.client.clone() {
                return Task::perform(
                    async move { c.install_runtime(RuntimeInstall::Umu).await.map_err(err) },
                    |r| Done(r.map(|_| "Installing umu-launcher".into())),
                );
            }
        }
        DoctorRun => return load_section_data(app, self::Section::Health),
        DoctorLoaded(Ok(rep)) => {
            app.doctor_loading = false;
            app.doctor = Some(rep);
        }
        DoctorLoaded(Err(e)) => {
            app.doctor_loading = false;
            app.notice = Some((e, true));
        }
        GlobalLoaded(Ok(loaded)) => {
            let (patch, runtimes) = *loaded;
            let gs = &mut app.global_settings;
            gs.loading = false;
            gs.loaded = true;
            gs.error = None;
            gs.patch = patch.unwrap_or_default();
            gs.runtimes = runtimes;
            gs.sandbox_home = gs
                .patch
                .sandbox_home
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
        }
        GlobalLoaded(Err(e)) => {
            app.global_settings.loading = false;
            app.global_settings.error = Some(e);
        }
        GlobalSaved(Ok(patch)) => {
            let gs = &mut app.global_settings;
            let prev_home = gs
                .patch
                .sandbox_home
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            let new_patch = patch.map(|b| *b).unwrap_or_default();
            let new_home = new_patch
                .sandbox_home
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            if gs.sandbox_home == prev_home {
                gs.sandbox_home = new_home;
            }
            gs.patch = new_patch;
            gs.error = None;
            app.notice = Some(("Global settings saved".into(), false));
        }
        GlobalSaved(Err(e)) => {
            app.global_settings.error = Some(e);
        }
        GlobalEdit(edit) => return handle_global_edit(app, edit),
        Capture => {
            return iced::window::latest().then(|id| match id {
                Some(id) => iced::window::screenshot(id).map(Captured),
                None => iced::exit(),
            });
        }
        Captured(shot) => {
            if let Some(plan) = &app.capture {
                let raw = shot.rgba.to_vec();
                let img = image::RgbaImage::from_raw(shot.size.width, shot.size.height, raw);
                match img.map(|img| img.save(&plan.path)) {
                    Some(Ok(())) => eprintln!("saved {}", plan.path.display()),
                    Some(Err(e)) => eprintln!("cannot save {}: {e}", plan.path.display()),
                    None => eprintln!("screenshot had an unexpected size"),
                }
            }
            return iced::exit();
        }
    }
    Task::none()
}

fn handle_global_edit(app: &mut App, edit: GlobalEdit) -> Task<Message> {
    match edit {
        GlobalEdit::RefreshAllMedia => return update(app, Message::RefreshMedia(None)),
        GlobalEdit::RefreshAllMetadata => return update(app, Message::RefreshMetadata(None)),
        GlobalEdit::SyncAllAchievements => return update(app, Message::SyncAchievements(None)),
        _ => {}
    }
    if !app.global_settings.loaded {
        return Task::none();
    }
    let gs = &mut app.global_settings;
    let mut set = sable_core::ConfigPatch::default();
    let mut clear = Vec::new();
    let mut sandbox = None;
    let mut mangohud_enabled = None;
    match edit {
        GlobalEdit::Runtime(id) => {
            gs.patch.runtime_id = id.clone();
            match id {
                Some(v) => set.runtime_id = Some(v),
                None => clear.push("runtime_id".to_string()),
            }
        }
        GlobalEdit::SandboxToggle(toggle, value) => {
            let base = gs.patch.sandbox.clone().unwrap_or_default();
            inspector::apply(
                &mut gs.patch,
                Edit::SandboxToggle {
                    toggle,
                    value,
                    base,
                },
            );
            let mut sp = sable_core::config::SandboxPatch::default();
            match toggle {
                inspector::SandboxToggle::Enabled => sp.enabled = Some(value),
                inspector::SandboxToggle::IsolateHome => sp.isolate_home = Some(value),
                inspector::SandboxToggle::IsolateNetwork => sp.isolate_network = Some(value),
                inspector::SandboxToggle::ReadOnlyGameDir => sp.read_only_game_dir = Some(value),
                inspector::SandboxToggle::BlockX11 => sp.block_x11 = Some(value),
                inspector::SandboxToggle::SandboxInstallers => sp.sandbox_installers = Some(value),
                inspector::SandboxToggle::AllowControllers => sp.allow_controllers = Some(value),
            }
            sandbox = Some(sp);
        }
        GlobalEdit::SandboxLockout => {
            let block_x11 = std::env::var_os("WAYLAND_DISPLAY").is_some();
            let base = gs.patch.sandbox.clone().unwrap_or_default();
            inspector::apply(&mut gs.patch, Edit::SandboxLockout { base, block_x11 });
            let mut sp = sable_core::config::SandboxPatch::lockout();
            sp.block_x11 = Some(block_x11);
            sandbox = Some(sp);
        }
        GlobalEdit::SandboxHomeField(v) => {
            gs.sandbox_home = v;
            return Task::none();
        }
        GlobalEdit::SandboxHomeSave => {
            let home = gs.sandbox_home.clone();
            inspector::apply(&mut gs.patch, Edit::SandboxHome(home.clone()));
            let trimmed = home.trim();
            if trimmed.is_empty() {
                clear.push("sandbox_home".to_string());
            } else {
                set.sandbox_home = Some(camino::Utf8PathBuf::from(trimmed));
            }
        }
        GlobalEdit::BrowseSandboxHome => {
            return Task::perform(
                panels::pick_folder("Choose default sandbox home folder"),
                |p| Message::GlobalEdit(GlobalEdit::SandboxHomePicked(p)),
            );
        }
        GlobalEdit::SandboxHomePicked(Some(path)) => {
            gs.sandbox_home = path.clone();
            inspector::apply(&mut gs.patch, Edit::SandboxHome(path.clone()));
            let trimmed = path.trim();
            if trimmed.is_empty() {
                clear.push("sandbox_home".to_string());
            } else {
                set.sandbox_home = Some(camino::Utf8PathBuf::from(trimmed));
            }
        }
        GlobalEdit::SandboxHomePicked(None) => return Task::none(),
        GlobalEdit::GameMode(v) => {
            gs.patch.gamemode = Some(v);
            set.gamemode = Some(v);
        }
        GlobalEdit::MangoHud(v) => {
            gs.patch
                .mangohud
                .get_or_insert_with(Default::default)
                .enabled = v;
            mangohud_enabled = Some(v);
        }
        GlobalEdit::InhibitSleep(v) => {
            gs.patch.inhibit_sleep = Some(v);
            set.inhibit_sleep = Some(v);
        }
        GlobalEdit::RefreshAllMedia
        | GlobalEdit::RefreshAllMetadata
        | GlobalEdit::SyncAllAchievements => return Task::none(),
    }
    if let Some(c) = app.client.clone() {
        return patch_global_task(c, set, clear, sandbox, mangohud_enabled);
    }
    Task::none()
}

fn run_command(app: &mut App, command: Command) -> Task<Message> {
    use Command::*;
    match command {
        SetMode(mode) => return update(app, Message::Mode(mode)),
        Section(sec) => return update(app, Message::Section(sec)),
        AddGame => return update(app, Message::Wizard(WizardMsg::Open)),
        _ => {}
    }
    let Some(c) = app.client.clone() else {
        return Task::none();
    };
    match command {
        Launch(slug) => Task::batch([
            load_detail_for(app, c.clone(), slug.clone()),
            launch_task(c, slug, None),
        ]),
        Open(slug) => load_detail_for(app, c, slug),
        Import(source) => import_task(c, source, None),
        InstallProton => update(app, Message::InstallGeProton),
        InstallUmu => update(app, Message::InstallUmu),
        Doctor => update(app, Message::Section(self::Section::Health)),
        RefreshArtwork => update(app, Message::RefreshMedia(None)),
        RefreshMetadata => update(app, Message::RefreshMetadata(None)),
        SyncAchievements => update(app, Message::SyncAchievements(None)),
        SetMode(_) | Section(_) | AddGame => Task::none(),
    }
}
