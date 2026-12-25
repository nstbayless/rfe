//! What is used of rcheevos (vendor/rcheevos), as its headers declare it. A test compares the
//! layouts with those of the C compiler (src/achievements.c).
#![allow(non_camel_case_types)]
use std::ffi::{c_char, c_int, c_uint, c_void};

pub enum rc_client_t {}
pub enum rc_client_async_handle_t {}
pub enum rc_disallowed_setting_t {}
type time_t = i64;
type Utf8 = *const c_char;

#[repr(C)]
pub struct rc_buffer_t {
    write: *mut u8,
    end: *mut u8,
    start: *mut u8,
    next: *mut c_void,
    data: [u8; 256],
}

#[repr(C)]
pub struct rc_api_request_t {
    pub url: Utf8,
    pub post_data: Utf8,
    pub content_type: Utf8,
    pub buffer: rc_buffer_t,
}

#[repr(C)]
pub struct rc_api_server_response_t {
    pub body: Utf8,
    pub body_length: usize,
    pub http_status_code: c_int,
}
/// Instead of a status: there was no answer, but there may be one later.
pub const RETRYABLE: c_int = -2;

#[repr(C)]
pub struct rc_client_user_t {
    pub display_name: Utf8,
    pub username: Utf8,
    pub token: Utf8,
    pub score: u32,
    pub score_softcore: u32,
    pub num_unread_messages: u32,
    pub avatar_url: Utf8,
    pub avatar_last_updated: time_t,
}

#[repr(C)]
pub struct rc_client_game_t {
    pub id: u32,
    pub console_id: u32,
    pub title: Utf8,
    pub hash: Utf8,
    pub badge_name: Utf8,
    pub badge_url: Utf8,
}

#[repr(C)]
#[derive(Default)]
pub struct rc_client_user_game_summary_t {
    pub num_core_achievements: u32,
    pub num_unofficial_achievements: u32,
    pub num_unlocked_achievements: u32,
    pub num_unsupported_achievements: u32,
    pub points_core: u32,
    pub points_unlocked: u32,
    pub beaten_time: time_t,
    pub completed_time: time_t,
}

#[repr(C)]
pub struct rc_client_achievement_t {
    pub title: Utf8,
    pub description: Utf8,
    pub badge_name: [c_char; 8],
    pub measured_progress: [c_char; 24],
    pub measured_percent: f32,
    pub id: u32,
    pub points: u32,
    pub unlock_time: time_t,
    pub state: u8,
    pub category: u8,
    pub bucket: u8,
    /// SOFTCORE, HARDCORE
    pub unlocked: u8,
    pub rarity: f32,
    pub rarity_hardcore: f32,
    pub kind: u8,
    pub badge_url: Utf8,
    pub badge_locked_url: Utf8,
}
pub const SOFTCORE: u8 = 1;
pub const HARDCORE: u8 = 2;

/// `rc_client_achievement_t::bucket`
pub mod bucket {
    pub const UNLOCKED: u8 = 2;
    pub const UNSUPPORTED: u8 = 3;
    pub const RECENTLY_UNLOCKED: u8 = 5;
    pub const ACTIVE_CHALLENGE: u8 = 6;
    pub const ALMOST_THERE: u8 = 7;
    pub const UNSYNCED: u8 = 8;
}

/// `rc_client_achievement_t::kind`
pub mod kind {
    pub const MISSABLE: u8 = 1;
    pub const PROGRESSION: u8 = 2;
    pub const WIN: u8 = 3;
}

#[repr(C)]
pub struct rc_client_achievement_bucket_t {
    pub achievements: *const *const rc_client_achievement_t,
    pub num_achievements: u32,
    pub label: Utf8,
    pub subset_id: u32,
    pub bucket_type: u8,
}

#[repr(C)]
pub struct rc_client_achievement_list_t {
    pub buckets: *const rc_client_achievement_bucket_t,
    pub num_buckets: u32,
}
/// Only promoted ones
pub const CATEGORY_CORE: c_int = 1;
pub const GROUPING_PROGRESS: c_int = 1;

#[repr(C)]
pub struct rc_client_leaderboard_t {
    pub title: Utf8,
    pub description: Utf8,
    pub tracker_value: Utf8,
    pub id: u32,
    pub state: u8,
    pub format: u8,
    pub lower_is_better: u8,
}

#[repr(C)]
pub struct rc_client_leaderboard_bucket_t {
    pub leaderboards: *const *const rc_client_leaderboard_t,
    pub num_leaderboards: u32,
    pub label: Utf8,
    pub subset_id: u32,
    pub bucket_type: u8,
}

#[repr(C)]
pub struct rc_client_leaderboard_list_t {
    pub buckets: *const rc_client_leaderboard_bucket_t,
    pub num_buckets: u32,
}

#[repr(C)]
pub struct rc_client_leaderboard_tracker_t {
    pub display: [c_char; 24],
    pub id: u32,
}

#[repr(C)]
pub struct rc_client_leaderboard_entry_t {
    pub user: Utf8,
    pub display: [c_char; 24],
    pub submitted: time_t,
    pub rank: u32,
    pub index: u32,
}

#[repr(C)]
pub struct rc_client_leaderboard_entry_list_t {
    pub entries: *const rc_client_leaderboard_entry_t,
    pub num_entries: u32,
    pub total_entries: u32,
    pub user_index: i32,
}

#[repr(C)]
pub struct rc_client_leaderboard_scoreboard_t {
    pub leaderboard_id: u32,
    pub submitted_score: [c_char; 24],
    pub best_score: [c_char; 24],
    pub new_rank: u32,
    pub num_entries: u32,
    pub top_entries: *const c_void,
    pub num_top_entries: u32,
}

#[repr(C)]
pub struct rc_client_server_error_t {
    pub error_message: Utf8,
    pub api: Utf8,
    pub result: c_int,
    pub related_id: u32,
}

#[repr(C)]
pub struct rc_client_event_t {
    pub kind: u32,
    pub achievement: *const rc_client_achievement_t,
    pub leaderboard: *const rc_client_leaderboard_t,
    pub leaderboard_tracker: *const rc_client_leaderboard_tracker_t,
    pub leaderboard_scoreboard: *const rc_client_leaderboard_scoreboard_t,
    pub server_error: *const rc_client_server_error_t,
    pub subset: *const c_void,
}

/// `rc_client_event_t::kind`
pub mod event {
    pub const ACHIEVEMENT_TRIGGERED: u32 = 1;
    pub const LEADERBOARD_STARTED: u32 = 2;
    pub const LEADERBOARD_FAILED: u32 = 3;
    pub const LEADERBOARD_SUBMITTED: u32 = 4;
    pub const CHALLENGE_SHOW: u32 = 5;
    pub const CHALLENGE_HIDE: u32 = 6;
    pub const PROGRESS_SHOW: u32 = 7;
    pub const PROGRESS_HIDE: u32 = 8;
    pub const PROGRESS_UPDATE: u32 = 9;
    pub const TRACKER_SHOW: u32 = 10;
    pub const TRACKER_HIDE: u32 = 11;
    pub const TRACKER_UPDATE: u32 = 12;
    pub const SCOREBOARD: u32 = 13;
    pub const RESET: u32 = 14;
    pub const GAME_COMPLETED: u32 = 15;
    pub const SERVER_ERROR: u32 = 16;
    pub const DISCONNECTED: u32 = 17;
    pub const RECONNECTED: u32 = 18;
}

/// Results
pub mod error {
    use std::ffi::c_int;
    pub const NO_GAME_LOADED: c_int = -29;
    pub const ACCESS_DENIED: c_int = -33;
    pub const INVALID_CREDENTIALS: c_int = -34;
    pub const EXPIRED_TOKEN: c_int = -35;
    pub const NOT_FOUND: c_int = -39;
}

const REGIONS: usize = 32;

#[repr(C)]
pub struct rc_libretro_memory_regions_t {
    data: [*mut u8; REGIONS],
    size: [usize; REGIONS],
    total_size: usize,
    count: u32,
}

#[repr(C)]
pub struct rc_libretro_core_memory_info_t {
    pub data: *mut u8,
    pub size: usize,
}

pub use crate::core::MemoryDescriptor as retro_memory_descriptor;

#[repr(C)]
pub struct retro_memory_map {
    pub descriptors: *const retro_memory_descriptor,
    pub num_descriptors: c_uint,
}

#[repr(C)]
pub struct rc_api_fetch_user_unlocks_request_t {
    pub username: Utf8,
    pub api_token: Utf8,
    pub game_id: u32,
    pub hardcore: u32,
}

#[repr(C)]
pub struct rc_api_response_t {
    pub succeeded: c_int,
    pub error_message: Utf8,
    pub error_code: Utf8,
    pub buffer: rc_buffer_t,
}

#[repr(C)]
pub struct rc_api_fetch_user_unlocks_response_t {
    pub achievement_ids: *const u32,
    pub num_achievement_ids: u32,
    pub response: rc_api_response_t,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct rc_hash_filereader_t {
    pub open: Option<unsafe extern "C" fn(Utf8) -> *mut c_void>,
    pub seek: Option<unsafe extern "C" fn(*mut c_void, i64, c_int)>,
    pub tell: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    pub read: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> usize>,
    pub close: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct rc_hash_cdreader_t {
    pub open_track: Option<unsafe extern "C" fn(Utf8, u32) -> *mut c_void>,
    pub read_sector: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, usize) -> usize>,
    pub close_track: Option<unsafe extern "C" fn(*mut c_void)>,
    pub first_track_sector: Option<unsafe extern "C" fn(*mut c_void) -> u32>,
    pub open_track_iterator: Option<unsafe extern "C" fn(Utf8, u32, *const rc_hash_iterator_t) -> *mut c_void>,
}
/// Instead of a track's number
pub mod track {
    pub const FIRST_DATA: u32 = u32::MAX;
    pub const LAST: u32 = u32::MAX - 1;
    pub const LARGEST: u32 = u32::MAX - 2;
    pub const SECOND_SESSION: u32 = u32::MAX - 3;
}

#[repr(C)]
pub struct rc_hash_callbacks_t {
    messages: [*const c_void; 2],
    pub filereader: rc_hash_filereader_t,
    pub cdreader: rc_hash_cdreader_t,
    encryption: [*const c_void; 2],
}

#[repr(C)]
pub struct rc_hash_iterator_t {
    buffer: *const u8,
    buffer_size: usize,
    algorithms: [u8; 12],
    index: c_int,
    path: Utf8,
    userdata: *mut c_void,
    pub callbacks: rc_hash_callbacks_t,
}

pub type ReadMemory = unsafe extern "C" fn(u32, *mut u8, u32, *mut rc_client_t) -> u32;
pub type Answer = unsafe extern "C" fn(*const rc_api_server_response_t, *mut c_void);
pub type ServerCall = unsafe extern "C" fn(*const rc_api_request_t, Answer, *mut c_void, *mut rc_client_t);
pub type Callback = unsafe extern "C" fn(c_int, Utf8, *mut rc_client_t, *mut c_void);
type EntriesCallback = unsafe extern "C" fn(c_int, Utf8, *mut rc_client_leaderboard_entry_list_t, *mut rc_client_t, *mut c_void);
type MemoryInfo = unsafe extern "C" fn(u32, *mut rc_libretro_core_memory_info_t);

extern "C" {
    pub fn rc_client_create(read_memory: ReadMemory, server_call: ServerCall) -> *mut rc_client_t;
    pub fn rc_client_destroy(client: *mut rc_client_t);
    pub fn rc_client_set_userdata(client: *mut rc_client_t, userdata: *mut c_void);
    pub fn rc_client_get_userdata(client: *const rc_client_t) -> *mut c_void;
    #[cfg(any(test, feature = "fake-pads"))]
    pub fn rc_client_set_host(client: *mut rc_client_t, host: Utf8);
    pub fn rc_client_set_hardcore_enabled(client: *mut rc_client_t, on: c_int);
    pub fn rc_client_get_hardcore_enabled(client: *const rc_client_t) -> c_int;
    pub fn rc_client_set_spectator_mode_enabled(client: *mut rc_client_t, on: c_int);
    pub fn rc_client_set_event_handler(client: *mut rc_client_t, handler: unsafe extern "C" fn(*const rc_client_event_t, *mut rc_client_t));
    pub fn rc_client_enable_logging(client: *mut rc_client_t, level: c_int, log: unsafe extern "C" fn(Utf8, *const rc_client_t));
    pub fn rc_client_begin_login_with_password(client: *mut rc_client_t, user: Utf8, password: Utf8, done: Callback, data: *mut c_void) -> *mut rc_client_async_handle_t;
    pub fn rc_client_begin_login_with_token(client: *mut rc_client_t, user: Utf8, token: Utf8, done: Callback, data: *mut c_void) -> *mut rc_client_async_handle_t;
    pub fn rc_client_get_user_info(client: *const rc_client_t) -> *const rc_client_user_t;
    pub fn rc_client_begin_load_game(client: *mut rc_client_t, hash: Utf8, done: Callback, data: *mut c_void) -> *mut rc_client_async_handle_t;
    pub fn rc_client_unload_game(client: *mut rc_client_t);
    pub fn rc_client_get_game_info(client: *const rc_client_t) -> *const rc_client_game_t;
    pub fn rc_client_get_user_game_summary(client: *const rc_client_t, summary: *mut rc_client_user_game_summary_t);
    pub fn rc_client_create_achievement_list(client: *mut rc_client_t, category: c_int, grouping: c_int) -> *mut rc_client_achievement_list_t;
    pub fn rc_client_destroy_achievement_list(list: *mut rc_client_achievement_list_t);
    pub fn rc_client_create_leaderboard_list(client: *mut rc_client_t, grouping: c_int) -> *mut rc_client_leaderboard_list_t;
    pub fn rc_client_destroy_leaderboard_list(list: *mut rc_client_leaderboard_list_t);
    pub fn rc_client_begin_fetch_leaderboard_entries(client: *mut rc_client_t, id: u32, first: u32, count: u32, done: EntriesCallback, data: *mut c_void) -> *mut rc_client_async_handle_t;
    pub fn rc_client_begin_fetch_leaderboard_entries_around_user(client: *mut rc_client_t, id: u32, count: u32, done: EntriesCallback, data: *mut c_void) -> *mut rc_client_async_handle_t;
    pub fn rc_client_destroy_leaderboard_entry_list(list: *mut rc_client_leaderboard_entry_list_t);
    pub fn rc_client_get_rich_presence_message(client: *mut rc_client_t, buffer: *mut c_char, size: usize) -> usize;
    pub fn rc_client_do_frame(client: *mut rc_client_t);
    pub fn rc_client_idle(client: *mut rc_client_t);
    pub fn rc_client_can_pause(client: *mut rc_client_t, frames: *mut u32) -> c_int;
    pub fn rc_client_reset(client: *mut rc_client_t);
    pub fn rc_client_progress_size(client: *mut rc_client_t) -> usize;
    pub fn rc_client_serialize_progress_sized(client: *mut rc_client_t, buffer: *mut u8, size: usize) -> c_int;
    pub fn rc_client_deserialize_progress_sized(client: *mut rc_client_t, buffer: *const u8, size: usize) -> c_int;

    pub fn rc_libretro_get_disallowed_settings_for_system(core: Utf8, console: u32) -> *const rc_disallowed_setting_t;
    pub fn rc_libretro_is_setting_allowed(settings: *const rc_disallowed_setting_t, key: Utf8, value: Utf8) -> c_int;
    pub fn rc_libretro_is_system_allowed(core: Utf8, console: u32) -> c_int;
    pub fn rc_libretro_memory_init(regions: *mut rc_libretro_memory_regions_t, map: *const retro_memory_map, info: MemoryInfo, console: u32) -> c_int;
    pub fn rc_libretro_memory_read(regions: *const rc_libretro_memory_regions_t, address: u32, buffer: *mut u8, count: u32) -> u32;

    pub fn rc_api_init_fetch_user_unlocks_request(request: *mut rc_api_request_t, of: *const rc_api_fetch_user_unlocks_request_t) -> c_int;
    pub fn rc_api_destroy_request(request: *mut rc_api_request_t);
    pub fn rc_api_process_fetch_user_unlocks_server_response(out: *mut rc_api_fetch_user_unlocks_response_t, response: *const rc_api_server_response_t) -> c_int;
    pub fn rc_api_destroy_fetch_user_unlocks_response(response: *mut rc_api_fetch_user_unlocks_response_t);

    pub fn rc_hash_initialize_iterator(iterator: *mut rc_hash_iterator_t, path: Utf8, data: *const u8, size: usize);
    pub fn rc_hash_destroy_iterator(iterator: *mut rc_hash_iterator_t);
    pub fn rc_hash_generate(hash: *mut c_char, console: u32, iterator: *const rc_hash_iterator_t) -> c_int;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    extern "C" {
        fn rfe_rc_layouts(count: *mut usize) -> *const usize;
    }

    #[test]
    fn layouts() {
        macro_rules! layouts {
            ($($t:ident: $last:ident;)*) => { [$((stringify!($t), size_of::<$t>(), offset_of!($t, $last))),*] };
        }
        let ours = layouts! {
            rc_api_request_t: buffer; rc_api_server_response_t: http_status_code; rc_client_user_t: avatar_last_updated;
            rc_client_game_t: badge_url; rc_client_user_game_summary_t: completed_time; rc_client_achievement_t: badge_locked_url;
            rc_client_achievement_bucket_t: bucket_type; rc_client_achievement_list_t: num_buckets; rc_client_leaderboard_t: lower_is_better;
            rc_client_leaderboard_bucket_t: bucket_type; rc_client_leaderboard_list_t: num_buckets; rc_client_leaderboard_tracker_t: id;
            rc_client_leaderboard_entry_t: index; rc_client_leaderboard_entry_list_t: user_index; rc_client_leaderboard_scoreboard_t: num_top_entries;
            rc_client_server_error_t: related_id; rc_client_event_t: subset; rc_libretro_memory_regions_t: count;
            rc_libretro_core_memory_info_t: size; retro_memory_descriptor: len; retro_memory_map: num_descriptors;
            rc_api_fetch_user_unlocks_request_t: hardcore; rc_api_fetch_user_unlocks_response_t: num_achievement_ids;
            rc_hash_filereader_t: close; rc_hash_cdreader_t: open_track_iterator; rc_hash_callbacks_t: encryption; rc_hash_iterator_t: callbacks;
        };
        let mut count = 0;
        let theirs = unsafe {
            let all = rfe_rc_layouts(&mut count);
            std::slice::from_raw_parts(all, count)
        };
        assert_eq!(count, ours.len() * 2);
        for ((name, size, last), theirs) in ours.into_iter().zip(theirs.chunks_exact(2)) {
            assert_eq!([size, last], theirs, "{name}");
        }
    }
}
