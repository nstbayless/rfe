/* How large rcheevos' structures are and where their last members are, to compare with
 * src/achievements/ffi.rs. */
#include "rc_api_user.h"
#include "rc_client.h"
#include "rc_hash.h"
#include "rc_libretro.h"

#define LAYOUT(type, last) sizeof(type), offsetof(type, last)

const size_t *rfe_rc_layouts(size_t *count)
{
    static const size_t all[] = {
        LAYOUT(rc_api_request_t, buffer),
        LAYOUT(rc_api_server_response_t, http_status_code),
        LAYOUT(rc_client_user_t, avatar_last_updated),
        LAYOUT(rc_client_game_t, badge_url),
        LAYOUT(rc_client_user_game_summary_t, completed_time),
        LAYOUT(rc_client_achievement_t, badge_locked_url),
        LAYOUT(rc_client_achievement_bucket_t, bucket_type),
        LAYOUT(rc_client_achievement_list_t, num_buckets),
        LAYOUT(rc_client_leaderboard_t, lower_is_better),
        LAYOUT(rc_client_leaderboard_bucket_t, bucket_type),
        LAYOUT(rc_client_leaderboard_list_t, num_buckets),
        LAYOUT(rc_client_leaderboard_tracker_t, id),
        LAYOUT(rc_client_leaderboard_entry_t, index),
        LAYOUT(rc_client_leaderboard_entry_list_t, user_index),
        LAYOUT(rc_client_leaderboard_scoreboard_t, num_top_entries),
        LAYOUT(rc_client_server_error_t, related_id),
        LAYOUT(rc_client_event_t, subset),
        LAYOUT(rc_libretro_memory_regions_t, count),
        LAYOUT(rc_libretro_core_memory_info_t, size),
        LAYOUT(struct retro_memory_descriptor, len),
        LAYOUT(struct retro_memory_map, num_descriptors),
        LAYOUT(rc_api_fetch_user_unlocks_request_t, hardcore),
        LAYOUT(rc_api_fetch_user_unlocks_response_t, num_achievement_ids),
        LAYOUT(rc_hash_filereader_t, close),
        LAYOUT(rc_hash_cdreader_t, open_track_iterator),
        LAYOUT(rc_hash_callbacks_t, encryption),
        LAYOUT(rc_hash_iterator_t, callbacks),
    };
    *count = sizeof(all) / sizeof(*all);
    return all;
}
