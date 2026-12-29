#ifndef VINCENNES_H
#define VINCENNES_H
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct VcCore VcCore;
/// Called on a core thread. `json` is not NUL-terminated and is only valid during the call.
typedef void (*vc_event_cb)(void *ctx, const uint8_t *json, size_t len);

typedef struct {
    uint16_t status;
    char *mime;
    char *csp;
    uint8_t *body;
    size_t body_len;
} VcResponse;

/// NULL if the core cannot start. The site view works without it.
VcCore *vc_new(const char *config_json, vc_event_cb cb, void *ctx);
/// Never NULL. Release with vc_string_free.
char *vc_call(VcCore *core, const char *request_json);
void vc_string_free(char *s);
/// False if the session is closed. Fill in *out only on true; release with vc_response_free.
bool vc_lab_fetch(VcCore *core, const char *session, const char *path, VcResponse *out);
void vc_response_free(VcResponse *response);
/// Returns once no callback is running or can start.
void vc_free(VcCore *core);

#ifdef __cplusplus
}
#endif
#endif
