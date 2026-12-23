/*
 * FreedomDesk viewer core: C ABI. Hand-written; keep in sync with src/ffi.rs.
 *
 * Ownership: every pointer returned by the library is owned by the library and released with
 * the matching *_free (strings: fd_string_free). Handles are opaque. Threading: fd_session_*
 * functions may be called from any thread (one poller thread plus the UI thread for input is
 * the intended use). fd_session_connect blocks: call it off the main thread.
 * Secrets: identity text is the device private key; keep it in the Keychain, never log it.
 */
#ifndef FREEDOMDESK_H
#define FREEDOMDESK_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct FdSession FdSession;
typedef struct FdGestures FdGestures;
typedef struct FdCancel FdCancel;

/* fd_session_poll_event results */
enum {
    FD_EVENT_ERROR = -1,
    FD_EVENT_TIMEOUT = 0,
    FD_EVENT_FRAME = 1,         /* fd_session_take_frame has a new picture */
    FD_EVENT_CURSOR_SHAPE = 2,  /* fd_session_cursor_shape changed */
    FD_EVENT_CURSOR_MOVED = 3,  /* fd_session_cursor_pos changed */
    FD_EVENT_ENDED = 4          /* session over: read fd_session_end_reason, then close */
};

/* FdAction.kind */
enum {
    FD_ACT_VIEW_CHANGED = 1,    /* local only: redraw; send fd_set_view (debounced) */
    FD_ACT_MOUSE_MOVE = 2,      /* a = x, b = y (0..65535) */
    FD_ACT_MOUSE_BUTTON = 3,    /* a = button (0 left,1 middle,2 right,3 back,4 forward), down */
    FD_ACT_SCROLL = 4,          /* a = dx, b = dy (wheel notches, +dy = up) */
    FD_ACT_KEY = 5,             /* a = X11 keysym, down */
    FD_ACT_TEXT = 6             /* a = Unicode code point */
};

typedef struct {
    uint32_t screen_width, screen_height;
    uint32_t video_width, video_height;
    int view_only; /* nonzero: the host ignores input in this session */
} FdHostInfo;

/* Decoded picture, straight RGBA8, width*height*4 bytes. Release with fd_frame_free. */
typedef struct {
    uint64_t seq;
    uint32_t width, height;
    const uint8_t *rgba;
    size_t rgba_len;
    /* Part of the host screen shown (host pixels) and the host screen size. */
    uint32_t region_x, region_y, region_w, region_h;
    uint32_t screen_width, screen_height;
    void *_owner; /* private */
} FdFrame;

typedef struct {
    uint32_t width, height, xhot, yhot;
    const uint8_t *rgba;
    size_t rgba_len;
    void *_owner; /* private */
} FdCursorShape;

typedef struct {
    int32_t x, y; /* host screen pixels */
    int visible;
} FdCursorPos;

typedef struct {
    int kind;
    int32_t a, b;
    int down;
} FdAction;

typedef struct {
    uint64_t id;
    int phase; /* 0 began, 1 moved, 2 ended, 3 cancelled */
    float x, y; /* view points */
    uint64_t t_ms;
} FdTouch;

typedef struct {
    float zoom; /* 1.0 = whole screen fitted */
    uint16_t x, y, w, h; /* visible part of the host screen, 0..65535 */
    float scale;         /* view points per host pixel */
    float origin_x, origin_y; /* host pixel at the viewport's top-left (negative = margin) */
} FdView;

/* Return nonzero to trust and continue. fingerprint is "ABCD-EFGH-..." (24 chars). */
typedef int (*FdTrustFn)(void *user, const char *fingerprint);

/* ---- strings, identity ---- */
void fd_string_free(char *s); /* zeroes, then frees; NULL ok */
char *fd_identity_generate(char **err_out);                              /* SECRET text; NULL on error */
char *fd_identity_fingerprint(const char *identity_text, char **err_out); /* public */

/* ---- session ---- */
/* Cancel handle for a pending connect. Trigger from any thread; free after connect returned. */
FdCancel *fd_cancel_new(void);
void fd_cancel_trigger(FdCancel *c);
void fd_cancel_free(FdCancel *c);
/* Blocks. NULL on failure with *err_out set (may be NULL). If expect_fingerprint is non-NULL the
 * host key must match it; otherwise trust is asked (TOFU) and NULL trust refuses. cancel may be NULL. */
FdSession *fd_session_connect(const char *host, uint16_t port, const char *identity_text,
                              const char *expect_fingerprint, const char *viewer_name,
                              FdTrustFn trust, void *user, FdCancel *cancel, char **err_out);
void fd_session_close(FdSession *s); /* sends Bye, joins threads, frees; NULL ok */
void fd_session_request_close(FdSession *s); /* non-blocking Bye; poll then returns ENDED; still call fd_session_close */
int fd_session_host_info(FdSession *s, FdHostInfo *out);  /* 0 ok, -1 bad args */
char *fd_session_host_name(FdSession *s);
char *fd_session_host_fingerprint(FdSession *s);
int fd_session_poll_event(FdSession *s, uint32_t timeout_ms);
char *fd_session_end_reason(FdSession *s);                /* NULL if not ended */
FdFrame *fd_session_take_frame(FdSession *s);             /* NULL if nothing new */
void fd_frame_free(FdFrame *f);
FdCursorShape *fd_session_cursor_shape(FdSession *s);     /* NULL if none yet */
void fd_cursor_shape_free(FdCursorShape *c);
int fd_session_cursor_pos(FdSession *s, FdCursorPos *out); /* 1 known, 0 unknown */
double fd_session_rtt_ms(FdSession *s);                    /* <0 unknown */

/* ---- input: 1 queued, 0 session ended / bad handle ---- */
int fd_send_mouse_move(FdSession *s, uint16_t x, uint16_t y);
int fd_send_mouse_button(FdSession *s, int button, int down);
int fd_send_scroll(FdSession *s, int16_t dx, int16_t dy);
int fd_send_key(FdSession *s, uint32_t keysym, int down);
int fd_send_text(FdSession *s, uint32_t codepoint);
int fd_request_keyframe(FdSession *s);
int fd_set_view(FdSession *s, uint16_t x, uint16_t y, uint16_t w, uint16_t h,
                uint32_t max_width, uint32_t max_height);
int fd_session_apply_action(FdSession *s, const FdAction *a);

/* ---- touch gestures (pure; see docs/ios-viewer.md) ---- */
FdGestures *fd_gestures_new(float vx, float vy, float vw, float vh,
                            uint32_t screen_w, uint32_t screen_h);
void fd_gestures_free(FdGestures *g);
/* keep_scale: nonzero for the on-screen keyboard, 0 for rotation (a fitted view is refitted). */
void fd_gestures_set_viewport(FdGestures *g, float vx, float vy, float vw, float vh, int keep_scale);
void fd_gestures_set_screen(FdGestures *g, uint32_t screen_w, uint32_t screen_h);
void fd_gestures_zoom_reset(FdGestures *g);
void fd_gestures_zoom_at(FdGestures *g, float factor, float x, float y);
void fd_gestures_center_on(FdGestures *g, uint16_t x, uint16_t y); /* host position 0..65535 */
void fd_gestures_set_pan_mode(FdGestures *g, int on);   /* one finger pans, two fingers scroll */
void fd_gestures_set_right_once(FdGestures *g, int on); /* next tap is a right click */
int fd_gestures_right_once(FdGestures *g);
void fd_gestures_touch(FdGestures *g, const FdTouch *evs, size_t n); /* one UI frame */
void fd_gestures_tick(FdGestures *g, uint64_t now_ms);
int fd_gestures_next_action(FdGestures *g, FdAction *out); /* 1 filled, 0 empty */
int fd_gestures_view(FdGestures *g, FdView *out);

#ifdef __cplusplus
}
#endif

#endif /* FREEDOMDESK_H */
