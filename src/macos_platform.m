#import <AppKit/AppKit.h>
#import <MediaPlayer/MediaPlayer.h>
#include <stdbool.h>
#include <stdint.h>

typedef bool (*MediaCommandCallback)(uint64_t session, int32_t command, double position);

void ymr_show_player_window(void) {
    NSApplication *app = NSApplication.sharedApplication;
    NSWindow *window = app.mainWindow;
    if (!window) {
        for (NSWindow *candidate in app.windows) {
            if (candidate.canBecomeMainWindow) {
                window = candidate;
                break;
            }
        }
    }
    if (!window) {
        return;
    }
    if ([app respondsToSelector:@selector(activate)]) {
        [app performSelector:@selector(activate)];
    } else {
        [app activateIgnoringOtherApps:YES];
    }
    [window deminiaturize:nil];
    [window makeKeyAndOrderFront:nil];
}

// Registration, removal and Now Playing updates run on the main queue.
static uint64_t activeSession;
static NSArray<MPRemoteCommand *> *registeredCommands;
static NSArray *registeredTargets;

void ymr_media_start(uint64_t session, MediaCommandCallback callback) {
    activeSession = session;
    MPRemoteCommandCenter *center = MPRemoteCommandCenter.sharedCommandCenter;
    // The array order matches handle_command in macos_media.rs.
    registeredCommands = @[
        center.togglePlayPauseCommand, center.playCommand, center.pauseCommand,
        center.nextTrackCommand, center.previousTrackCommand,
        center.changePlaybackPositionCommand
    ];
    NSMutableArray *targets = [NSMutableArray arrayWithCapacity:registeredCommands.count];
    [registeredCommands enumerateObjectsUsingBlock:^(MPRemoteCommand *command,
                                                      NSUInteger index,
                                                      BOOL *stop) {
        (void)stop;
        command.enabled = YES;
        id target = [command addTargetWithHandler:^MPRemoteCommandHandlerStatus(MPRemoteCommandEvent *event) {
            double position = 0;
            if ([event isKindOfClass:MPChangePlaybackPositionCommandEvent.class]) {
                position = ((MPChangePlaybackPositionCommandEvent *)event).positionTime;
            }
            return callback(session, (int32_t)index, position)
                ? MPRemoteCommandHandlerStatusSuccess
                : MPRemoteCommandHandlerStatusCommandFailed;
        }];
        [targets addObject:target];
    }];
    registeredTargets = targets;
}

void ymr_media_stop(uint64_t session) {
    if (session != activeSession) {
        return;
    }
    activeSession = 0;
    [registeredCommands enumerateObjectsUsingBlock:^(MPRemoteCommand *command,
                                                      NSUInteger index,
                                                      BOOL *stop) {
        (void)stop;
        [command removeTarget:registeredTargets[index]];
        command.enabled = NO;
    }];
    registeredCommands = nil;
    registeredTargets = nil;
    MPNowPlayingInfoCenter *center = MPNowPlayingInfoCenter.defaultCenter;
    center.nowPlayingInfo = nil;
    center.playbackState = MPNowPlayingPlaybackStateStopped;
}

void ymr_media_publish(uint64_t session, const char *title, const char *artist,
                       double duration, double position, bool playing) {
    @autoreleasepool {
        NSDictionary *info = title ? @{
            MPMediaItemPropertyTitle: @(title),
            MPMediaItemPropertyArtist: @(artist),
            MPMediaItemPropertyPlaybackDuration: @(duration),
            MPNowPlayingInfoPropertyElapsedPlaybackTime: @(position),
            MPNowPlayingInfoPropertyPlaybackRate: @(playing ? 1.0 : 0.0),
        } : nil;
        dispatch_async(dispatch_get_main_queue(), ^{
            if (session != activeSession) {
                return;
            }
            MPNowPlayingInfoCenter *center = MPNowPlayingInfoCenter.defaultCenter;
            center.nowPlayingInfo = info;
            center.playbackState = !info ? MPNowPlayingPlaybackStateStopped
                : playing ? MPNowPlayingPlaybackStatePlaying : MPNowPlayingPlaybackStatePaused;
        });
    }
}
