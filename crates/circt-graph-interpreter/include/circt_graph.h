#ifndef CIRCT_GRAPH_H
#define CIRCT_GRAPH_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define CIRCT_GRAPH_ABI_VERSION 1u

uint32_t circt_graph_abi_version(void);

/* Send a UTF-8 JSON object of exactly len bytes. Use session 0 with op=open.
 * The result is an independent handle, even for a diagnostic. Zero signals
 * failure to allocate a reply. Input bytes remain owned by the caller.
 * The open reply contains the decimal session ID as a JSON string.
 * Different sessions may execute concurrently. Requests to one session are
 * serialized. A release prevents new work and lets in-flight calls finish. */
uint64_t circt_graph_request(uint64_t session, const uint8_t *json, size_t len);

/* Return the session ID in a successful open reply, or zero for all other
 * handles. This is the same session as the JSON value. Release it once. */
uint64_t circt_graph_result_session(uint64_t result);

/* Size in bytes, excluding any NUL. Copy writes the complete JSON reply,
 * without a terminator. On a stale handle, invalid destination or short
 * buffer it writes nothing and returns zero. */
size_t circt_graph_result_size(uint64_t result);
size_t circt_graph_result_copy(uint64_t result, uint8_t *out, size_t capacity);

/* Call once per result and once per session. Returns zero on success,
 * one for an invalid handle or a negative value on internal failure. */
int32_t circt_graph_release(uint64_t handle);

#ifdef __cplusplus
}
#endif

#endif
