// What switch-step needs of libnx that is inline in its headers (pad
// reading, romfs) or easier to keep in C (audout's buffer records). Built
// by build.rs with clang against libnx's and devkitA64's headers.

#include <malloc.h>
#include <string.h>
#include <switch.h>
#include <stdio.h>
#include <unistd.h>

// ---- Pad -----------------------------------------------------------------

static PadState pad;

// Player 1 (a pair of Joy-Con, a Pro Controller) and the handheld's
// Joy-Con, as one pad.
void glue_pad_init(void) {
    padConfigureInput(1, HidNpadStyleSet_NpadStandard);
    padInitializeDefault(&pad);
}

// The pad now: HidNpadButton bits, and the sticks (-32767..32767, up is +).
void glue_pad_read(u64 *buttons, s32 sticks[4]) {
    padUpdate(&pad);
    *buttons = padGetButtons(&pad);
    HidAnalogStickState l = padGetStickPos(&pad, 0);
    HidAnalogStickState r = padGetStickPos(&pad, 1);
    sticks[0] = l.x;
    sticks[1] = l.y;
    sticks[2] = r.x;
    sticks[3] = r.y;
}

// ---- RomFS (the NRO's own files) -----------------------------------------

u32 glue_romfs_init(void) { return romfsInit(); }

// ---- Memory --------------------------------------------------------------

// The process's memory in use and in all, in bytes.
void glue_memory(u64 *used, u64 *total) {
    *used = 0;
    *total = 0;
    svcGetInfo(used, InfoType_UsedMemorySize, CUR_PROCESS_HANDLE, 0);
    svcGetInfo(total, InfoType_TotalMemorySize, CUR_PROCESS_HANDLE, 0);
}

// Whether the NRO runs as an application (launched over a game, all the
// memory) rather than an applet (from the album, far less).
int glue_is_application(void) {
    AppletType t = appletGetAppletType();
    return t == AppletType_Application || t == AppletType_SystemApplication;
}

// ---- Sound (audout, 48 kHz stereo 16-bit) --------------------------------

#define AUDIO_BUFFERS 3

static AudioOutBuffer audio_buffers[AUDIO_BUFFERS];
static AudioOutBuffer *audio_free[AUDIO_BUFFERS];
static int audio_free_count;
static size_t audio_bytes;

// Opens audout for grains of `frames` stereo frames. 0 on success.
u32 glue_audio_init(u32 frames) {
    audio_bytes = (size_t)frames * 2 * sizeof(s16);
    size_t size = (audio_bytes + 0xfff) & ~(size_t)0xfff;
    Result rc = audoutInitialize();
    if (R_FAILED(rc))
        return rc;
    for (int i = 0; i < AUDIO_BUFFERS; i++) {
        void *mem = memalign(0x1000, size);
        if (!mem)
            return MAKERESULT(Module_Libnx, LibnxError_OutOfMemory);
        memset(mem, 0, size);
        audio_buffers[i].next = NULL;
        audio_buffers[i].buffer = mem;
        audio_buffers[i].buffer_size = size;
        audio_buffers[i].data_size = audio_bytes;
        audio_buffers[i].data_offset = 0;
        audio_free[i] = &audio_buffers[i];
    }
    audio_free_count = AUDIO_BUFFERS;
    return audoutStartAudioOut();
}

// Queues one grain; waits while every buffer is still queued (this paces
// the mixer's thread).
void glue_audio_play(const s16 *samples) {
    while (audio_free_count == 0) {
        AudioOutBuffer *released = NULL;
        u32 count = 0;
        audoutWaitPlayFinish(&released, &count, UINT64_MAX);
        // audout hands back one record a call; take every one released.
        while (released) {
            audio_free[audio_free_count++] = released;
            released = NULL;
            count = 0;
            if (R_FAILED(audoutGetReleasedAudioOutBuffer(&released, &count)) || count == 0)
                break;
        }
    }
    AudioOutBuffer *b = audio_free[--audio_free_count];
    memcpy(b->buffer, samples, audio_bytes);
    b->data_size = audio_bytes;
    audoutAppendAudioOutBuffer(b);
}

// ---- Watchdog ------------------------------------------------------------
//
// A thread of libnx's own (no Rust, no newlib stdio) that writes, once a
// second, each watched thread's stage and round count to
// sdmc:/switch/dothack/watch.txt through the FS service directly, flushed
// each line: it keeps working when stdout is wedged, and its lines survive
// a forced power-off.

static Thread watch_thread;
static const volatile u32 *watch_stage;
static const volatile u64 *watch_rounds;
static const volatile u64 *watch_pictures;
static u32 watch_count;

static void watch_main(void *arg) {
    (void)arg;
    FsFileSystem *sd = fsdevGetDeviceFileSystem("sdmc");
    if (!sd)
        return;
    const char *path = "/switch/dothack/watch.txt";
    fsFsDeleteFile(sd, path);
    fsFsCreateFile(sd, path, 0, 0);
    FsFile f;
    if (R_FAILED(fsFsOpenFile(sd, path, FsOpenMode_Write | FsOpenMode_Append, &f)))
        return;
    s64 at = 0;
    u64 last[8] = {0};
    u64 t0 = armGetSystemTick();
    for (;;) {
        svcSleepThread(1000000000LL);
        char line[512];
        int n = snprintf(line, sizeof line, "%.1f s:", armTicksToNs(armGetSystemTick() - t0) / 1e9);
        for (u32 i = 0; i < watch_count && i < 8; i++) {
            u64 r = watch_rounds[i];
            n += snprintf(line + n, sizeof line - n, " [%u] rounds %llu (+%llu) stage %u%s", i,
                          (unsigned long long)r, (unsigned long long)(r - last[i]), watch_stage[i],
                          r == last[i] ? " STOPPED" : "");
            last[i] = r;
        }
        n += snprintf(line + n, sizeof line - n, " | movie pictures %llu\n", (unsigned long long)*watch_pictures);
        if (n > (int)sizeof line)
            n = sizeof line;
        if (R_SUCCEEDED(fsFileWrite(&f, at, line, n, FsWriteOption_Flush)))
            at += n;
        // log.txt's lines onto the card too: without this they sit in the
        // FS cache, and a power-off loses them (the NULs at its end).
        fsync(1);
    }
}

// Starts the watchdog on core 1, above every thread of the game's.
u32 glue_watch_start(const u32 *stage, const u64 *rounds, u32 count, const u64 *pictures) {
    watch_stage = stage;
    watch_rounds = rounds;
    watch_count = count;
    watch_pictures = pictures;
    Result rc = threadCreate(&watch_thread, watch_main, NULL, NULL, 0x10000, 0x24, 1);
    if (R_SUCCEEDED(rc))
        rc = threadStart(&watch_thread);
    return rc;
}

// ---- Cross saves (cloud.rs) ----------------------------------------------

// The BSD sockets (std's TCP, the resolver) for the cross saves' HTTPS.
// 0 when up.
u32 glue_net_init(void) { return socketInitializeDefault(); }

// The system's shared font (its standard Latin one), copied out: its
// TrueType bytes at *data (malloc'd, the caller frees) and their length.
// 0 when copied.
u32 glue_font(void **data, u64 *size) {
    *data = NULL;
    *size = 0;
    Result rc = plInitialize(PlServiceType_User);
    if (R_FAILED(rc)) return rc;
    PlFontData font;
    rc = plGetSharedFontByType(&font, PlSharedFontType_Standard);
    if (R_SUCCEEDED(rc)) {
        void *copy = malloc(font.size);
        if (copy) {
            memcpy(copy, font.address, font.size);
            *data = copy;
            *size = font.size;
        } else {
            rc = 1;
        }
    }
    plExit();
    return rc;
}

/* The console's time zone, in seconds from UTC (for times shown). */
u32 glue_tz_offset(s32 *offset) {
    u64 now = 0;
    Result rc = timeGetCurrentTime(TimeType_UserSystemClock, &now);
    if (R_FAILED(rc)) return rc;
    TimeCalendarTime cal;
    TimeCalendarAdditionalInfo info;
    rc = timeToCalendarTimeWithMyRule(now, &cal, &info);
    if (R_FAILED(rc)) return rc;
    *offset = info.offset;
    return 0;
}
