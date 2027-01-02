/* Compile against the installed header and the shared library. */
#include "circt_graph.h"
#include <assert.h>
#include <inttypes.h>
#include <stdlib.h>
#include <string.h>

static const char open_request[] =
    "{\"op\":\"open\",\"graph\":{\"format\":\"circt.construction.v2\","
    "\"top\":\"Loopback\",\"modules\":[{\"name\":\"Loopback\",\"public\":true,"
    "\"external\":null,\"annotations\":[],\"objects\":[],\"items\":["
    "{\"op\":\"input\",\"name\":\"a\",\"type\":{\"kind\":\"uint\",\"width\":129}},"
    "{\"op\":\"output\",\"name\":\"y\",\"type\":{\"kind\":\"uint\",\"width\":129}}],"
    "\"body\":[{\"op\":\"connect\",\"dst\":1,\"src\":0}]}]}}";

static char *reply(uint64_t session, const char *json, int success) {
    uint64_t id = circt_graph_request(session, (const uint8_t *)json, strlen(json));
    assert(id != 0);
    size_t size = circt_graph_result_size(id);
    assert(size > 0);
    uint8_t *out = calloc(size + 1, 1);
    assert(out);
    assert(circt_graph_result_copy(id, out, size - 1) == 0);
    assert(out[0] == 0);
    assert(circt_graph_result_copy(id, out, size) == size);
    uint64_t opened = circt_graph_result_session(id);
    if (session == 0 && success) {
        const char *prefix = "\"value\":\"";
        const char *value = strstr((char *)out, prefix);
        assert(value && opened && opened == strtoumax(value + strlen(prefix), NULL, 10));
        assert(circt_graph_result_session(opened) == 0);
    } else {
        assert(opened == 0);
    }
    assert(circt_graph_release(id) == 0);
    assert(circt_graph_result_session(id) == 0);
    assert(circt_graph_result_copy(id, out, size) == 0);
    assert(circt_graph_release(id) == 1);
    assert(strstr((char *)out, success ? "\"ok\":true" : "\"ok\":false"));
    return (char *)out;
}

static uint64_t open_graph(const char *request) {
    char *opened = reply(0, request, 1);
    const char *prefix = "\"value\":\"";
    char *id = strstr(opened, prefix);
    assert(id);
    uint64_t session = strtoumax(id + strlen(prefix), NULL, 10);
    assert(session && circt_graph_result_size(session) == 0);
    free(opened);
    return session;
}

static void verify_events(void) {
    uint64_t session = open_graph(
        "{\"op\":\"open\",\"graph\":{\"format\":\"circt.construction.v2\","
        "\"top\":\"Log\",\"modules\":[{\"name\":\"Log\",\"items\":["
        "{\"op\":\"input\",\"name\":\"clk\",\"type\":{\"kind\":\"clock\"}},"
        "{\"op\":\"literal\",\"value\":\"1\",\"type\":{\"kind\":\"bool\"}}],"
        "\"body\":[{\"op\":\"verify\",\"kind\":\"printf\",\"clock\":0,"
        "\"enable\":1,\"args\":[1],\"message\":\"%d\",\"name\":\"print\"}]}]}}");
    free(reply(session, "{\"op\":\"step\",\"clocks\":[\"clk\"],\"cycles\":1}", 1));
    const char *request = "{\"op\":\"events\"}";
    char *data = reply(session, request, 1);
    assert(strstr(data, "\"kind\":\"printf\"") && strstr(data, "\"args\":[\"1\"]"));
    assert(strstr(data, "\"path\":\"print\"") && strstr(data, "\"loc\":null"));
    free(data);
    data = reply(session, request, 1);
    assert(strstr(data, "\"value\":[]"));
    free(data);
    assert(circt_graph_release(session) == 0);
}

int main(void) {
    assert(circt_graph_abi_version() == CIRCT_GRAPH_ABI_VERSION);
    assert(circt_graph_result_size(0) == 0);
    assert(circt_graph_release(0) == 1);
    free(reply(0, "[]", 0));
    free(reply(0, "{}", 0));
    free(reply(0, "{\"op\":\"open\",\"graph\":null}", 0));
    verify_events();
    uint64_t session = open_graph(open_request);
    const char *request =
        "{\"op\":\"run\",\"inputs\":{\"a\":\"340282366920938463463374607431768211457\"},"
        "\"outputs\":[\"y\"]}";
    char *data = reply(session, request, 1);
    assert(strstr(data, "\"y\":\"340282366920938463463374607431768211457\""));
    free(data);
    free(reply(session, "{\"op\":\"run\",\"inputs\":{\"a\":0}}", 0));
    free(reply(session, "{\"op\":\"run\",\"inputs\":{\"a\":\"0x4\"}}", 0));
    free(reply(session, "{\"op\":\"peek\",\"outputs\":[\"missing\"]}", 0));
    free(reply(session, "{\"op\":\"unsupported\"}", 0));
    free(reply(session, "{\"op\":\"step\",\"clocks\":[],\"cycles\":1}", 0));
    free(reply(session, "{\"op\":\"reset\",\"unknown\":true}", 0));
    assert(circt_graph_release(session) == 0);
    free(reply(session, request, 0));
    assert(circt_graph_release(session) == 1);
    return 0;
}
