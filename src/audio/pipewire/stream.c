// The PipeWire headers define the SPA layout. Only the system library is loaded at runtime.
#include <dlfcn.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>

struct api {
    __typeof__(&pw_init) init;
    __typeof__(&pw_deinit) deinit;
    __typeof__(&pw_thread_loop_new) loop_new;
    __typeof__(&pw_thread_loop_start) loop_start;
    __typeof__(&pw_thread_loop_get_loop) loop_get;
    __typeof__(&pw_thread_loop_lock) lock;
    __typeof__(&pw_thread_loop_unlock) unlock;
    __typeof__(&pw_thread_loop_stop) loop_stop;
    __typeof__(&pw_thread_loop_destroy) loop_destroy;
    __typeof__(&pw_properties_new) properties_new;
    __typeof__(&pw_properties_free) properties_free;
    __typeof__(&pw_properties_set) properties_set;
    __typeof__(&pw_stream_new_simple) stream_new;
    __typeof__(&pw_stream_destroy) stream_destroy;
    __typeof__(&pw_stream_connect) connect;
    __typeof__(&pw_stream_dequeue_buffer) dequeue;
    __typeof__(&pw_stream_queue_buffer) queue;
};

struct host {
    void *library;
    struct api api;
    struct pw_thread_loop *loop;
};

typedef void (*process_fn)(void *, float *, size_t);
typedef void (*state_fn)(void *, int);

struct stream {
    struct host *host;
    struct pw_stream *handle;
    bool capture;
    pthread_mutex_t render_callback;
    process_fn process;
    void *process_data;
    state_fn state;
    void *state_data;
};

static const uint32_t rate = 48000;
static const uint32_t hop = 480;

struct host *noisetrim_pw_host_new(void)
{
    bool initialized = false;
    struct host *host = calloc(1, sizeof(*host));
    if (!host)
        return NULL;
    host->library = dlopen("libpipewire-0.3.so.0", RTLD_NOW | RTLD_LOCAL);
    if (!host->library)
        goto fail;
#define LOAD(field, name) do { \
    host->api.field = dlsym(host->library, #name); \
    if (!host->api.field) goto fail; \
} while (0)
    LOAD(init, pw_init);
    LOAD(deinit, pw_deinit);
    LOAD(loop_new, pw_thread_loop_new);
    LOAD(loop_start, pw_thread_loop_start);
    LOAD(loop_get, pw_thread_loop_get_loop);
    LOAD(lock, pw_thread_loop_lock);
    LOAD(unlock, pw_thread_loop_unlock);
    LOAD(loop_stop, pw_thread_loop_stop);
    LOAD(loop_destroy, pw_thread_loop_destroy);
    LOAD(properties_new, pw_properties_new);
    LOAD(properties_free, pw_properties_free);
    LOAD(properties_set, pw_properties_set);
    LOAD(stream_new, pw_stream_new_simple);
    LOAD(stream_destroy, pw_stream_destroy);
    LOAD(connect, pw_stream_connect);
    LOAD(dequeue, pw_stream_dequeue_buffer);
    LOAD(queue, pw_stream_queue_buffer);
#undef LOAD
    host->api.init(NULL, NULL);
    initialized = true;
    host->loop = host->api.loop_new("noisetrim-pipewire", NULL);
    if (host->loop && host->api.loop_start(host->loop) >= 0)
        return host;
fail:
    if (host->loop)
        host->api.loop_destroy(host->loop);
    if (initialized)
        host->api.deinit();
    if (host->library)
        dlclose(host->library);
    free(host);
    return NULL;
}

void noisetrim_pw_host_drop(struct host *host)
{
    host->api.loop_stop(host->loop);
    host->api.loop_destroy(host->loop);
    host->api.deinit();
    dlclose(host->library);
    free(host);
}

static void state_changed(void *data, enum pw_stream_state old,
                          enum pw_stream_state state, const char *error)
{
    (void)old;
    (void)error;
    struct stream *stream = data;
    stream->state(stream->state_data, state);
}

static void process(void *data)
{
    struct stream *stream = data;
    struct api *api = &stream->host->api;
    struct pw_buffer *buffer;
    while ((buffer = api->dequeue(stream->handle)) != NULL) {
        if (buffer->buffer->n_datas != 1)
            goto done;
        struct spa_data *pcm = &buffer->buffer->datas[0];
        if (!pcm->data || !pcm->chunk)
            goto done;

        if (stream->capture) {
            uint32_t offset = pcm->chunk->offset;
            uint32_t size = pcm->chunk->size;
            if (offset > pcm->maxsize || offset % sizeof(float) || size > pcm->maxsize - offset)
                goto done;
            if (size && stream->process)
                stream->process(stream->process_data, (float *)((char *)pcm->data + offset),
                                size / sizeof(float));
        } else {
            uint64_t frames = buffer->requested ? buffer->requested : hop;
            frames = SPA_MIN(frames, pcm->maxsize / sizeof(float));
            bool rendered = false;
            // Replacing a render callback never blocks the audio thread.
            if (pthread_mutex_trylock(&stream->render_callback) == 0) {
                if (stream->process) {
                    stream->process(stream->process_data, pcm->data, frames);
                    rendered = true;
                }
                pthread_mutex_unlock(&stream->render_callback);
            }
            if (!rendered)
                memset(pcm->data, 0, frames * sizeof(float));
            pcm->chunk->offset = 0;
            pcm->chunk->size = frames * sizeof(float);
            pcm->chunk->stride = sizeof(float);
            buffer->size = frames;
        }

    done:
        api->queue(stream->handle, buffer);
        if (!stream->capture)
            break;
    }
}

static const struct pw_stream_events events = {
    .version = PW_VERSION_STREAM_EVENTS,
    .state_changed = state_changed,
    .process = process,
};

struct stream *noisetrim_pw_stream_new(struct host *host, const char *target,
                                       state_fn state, void *state_data,
                                       process_fn callback, void *process_data)
{
    struct stream *stream = calloc(1, sizeof(*stream));
    if (!stream)
        return NULL;
    *stream = (struct stream) {
        .host = host, .capture = target != NULL,
        .state = state, .state_data = state_data,
        .process = callback, .process_data = process_data,
    };
    if (pthread_mutex_init(&stream->render_callback, NULL) != 0) {
        free(stream);
        return NULL;
    }
    struct api *api = &host->api;
    struct pw_properties *props = api->properties_new(
        PW_KEY_APP_NAME, "NoiseTrim", PW_KEY_MEDIA_TYPE, "Audio",
        PW_KEY_NODE_LATENCY, "480/48000", PW_KEY_NODE_RATE, "1/48000", NULL);
    if (!props)
        goto fail;
    int result;
    if (target) {
        api->properties_set(props, PW_KEY_MEDIA_CATEGORY, "Capture");
        api->properties_set(props, PW_KEY_MEDIA_ROLE, "Communication");
        api->properties_set(props, "node.dont-fallback", "true");
        result = api->properties_set(props, PW_KEY_TARGET_OBJECT, target);
    } else {
        api->properties_set(props, PW_KEY_NODE_NAME, "mic_cleaner_input");
        api->properties_set(props, PW_KEY_NODE_DESCRIPTION, "NoiseTrim Microphone");
        api->properties_set(props, PW_KEY_NODE_VIRTUAL, "true");
        api->properties_set(props, PW_KEY_PRIORITY_SESSION, "1");
        result = api->properties_set(props, PW_KEY_MEDIA_CLASS, "Audio/Source");
    }
    if (result < 0) {
        api->properties_free(props);
        goto fail;
    }

    uint8_t bytes[256];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(bytes, sizeof(bytes));
    const struct spa_pod *format = spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat,
        &SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32, .rate = rate,
                                .channels = 1, .position = { SPA_AUDIO_CHANNEL_MONO }));
    api->lock(host->loop);
    stream->handle = api->stream_new(api->loop_get(host->loop), "NoiseTrim", props, &events, stream);
    if (stream->handle) {
        enum pw_stream_flags flags = PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS;
        if (target)
            flags |= PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_DONT_RECONNECT;
        if (api->connect(stream->handle, target ? PW_DIRECTION_INPUT : PW_DIRECTION_OUTPUT,
                         PW_ID_ANY, flags, &format, 1) >= 0) {
            api->unlock(host->loop);
            return stream;
        }
        api->stream_destroy(stream->handle);
    }
    api->unlock(host->loop);
fail:
    pthread_mutex_destroy(&stream->render_callback);
    free(stream);
    return NULL;
}

void noisetrim_pw_stream_drop(struct stream *stream)
{
    struct host *host = stream->host;
    host->api.lock(host->loop);
    host->api.stream_destroy(stream->handle);
    host->api.unlock(host->loop);
    pthread_mutex_destroy(&stream->render_callback);
    free(stream);
}

void noisetrim_pw_set_process(struct stream *stream, process_fn callback, void *data)
{
    pthread_mutex_lock(&stream->render_callback);
    stream->process = callback;
    stream->process_data = data;
    pthread_mutex_unlock(&stream->render_callback);
}
