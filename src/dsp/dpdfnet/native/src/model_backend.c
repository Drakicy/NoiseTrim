#include "backend.h"
#include "full_model.h"
#include "int8_matrix.h"
#if defined(DPDF_HAS_AVX_VNNI) || defined(DPDF_HAS_AVX512_VNNI)
#ifdef _MSC_VER
#include <intrin.h>
#else
#include <cpuid.h>
#endif
#endif
#ifndef DPDF_MODEL_SIZE
#error DPDF_MODEL_SIZE must identify the compiled graph.
#endif
#if defined(DPDF_HAS_AVX_VNNI) || defined(DPDF_HAS_AVX512_VNNI)
static void read_cpuid(int leaf, int subleaf, unsigned int registers[4]) {
#ifdef _MSC_VER
    int result[4];
    __cpuidex(result, leaf, subleaf);
    for (int i = 0; i < 4; ++i) registers[i] = (unsigned int)result[i];
#else
    __cpuid_count(leaf, subleaf, registers[0], registers[1], registers[2], registers[3]);
#endif
}
#endif

#ifdef DPDF_HAS_AVX512_VNNI
static unsigned int xcr0(void) {
#ifdef _MSC_VER
    return (unsigned int)_xgetbv(0);
#else
    unsigned int low, high;
    __asm__ volatile ("xgetbv" : "=a"(low), "=d"(high) : "c"(0));
    return low;
#endif
}
#endif

enum dpdf_qisa dpdf_select_qisa(void) {
    /* This also checks OS support for the XMM and YMM state. */
    if (!dpdf_has_avx2()) return DPDF_QISA_UNSUPPORTED;
#if defined(DPDF_HAS_AVX_VNNI) || defined(DPDF_HAS_AVX512_VNNI)
    unsigned int features[4];
    read_cpuid(7, 0, features);
#endif
#ifdef DPDF_HAS_AVX_VNNI
    if (features[0] >= 1) {
        unsigned int extended[4];
        read_cpuid(7, 1, extended);
        if (extended[0] & (1u << 4)) return DPDF_QISA_AVX_VNNI;
    }
#endif
#ifdef DPDF_HAS_AVX512_VNNI
    const unsigned int avx512f_vl = (1u << 16) | (1u << 31);
    const unsigned int avx512vnni = 1u << 11;
    const unsigned int avx512_state = 0xe6; /* XMM, YMM, opmask and ZMM state */
    if ((features[1] & avx512f_vl) == avx512f_vl &&
        (features[2] & avx512vnni) &&
        (xcr0() & avx512_state) == avx512_state) return DPDF_QISA_AVX512_VNNI;
#endif
    return DPDF_QISA_AVX2;
}

static void *create(const float *weights, size_t count) {
    return dpdf_model_create_config(weights, count, DPDF_EXPERIMENTAL_INT8, 8, 7);
}
static int process(void *m, const float *x, const float *s, float *y, float *t) {
    return dpdf_model_process(m, x, s, y, t);
}
static size_t owned_bytes(const void *m) { return dpdf_model_owned_bytes(m); }
static void destroy(void *m) { dpdf_model_destroy(m); }
#if DPDF_MODEL_SIZE == 2
#define BACKEND_FUNCTION dpdfnet_backend2
#define MODEL_NAME "dpdfnet2_48khz_hr"
#define WEIGHT_HASH "cb7248b8fccbff7b32f254ec2ed0061e604514b2ccd98d997cd081a876424e7b"
#define WEIGHT_COUNT 2582444
#define STATE_COUNT 56436
#elif DPDF_MODEL_SIZE == 8
#define BACKEND_FUNCTION dpdfnet_backend8
#define MODEL_NAME "dpdfnet8_48khz_hr"
#define WEIGHT_HASH "5a5bb67a8619090c54dc2793536fe813fe38123b236d445f3433aafe3075529d"
#define WEIGHT_COUNT 3633068
#define STATE_COUNT 90228
#else
#error Unsupported model size.
#endif
const dpdfnet_backend *BACKEND_FUNCTION(void) {
    static const dpdfnet_backend backend = {
        {DPDFNET_ABI_VERSION, MODEL_NAME, WEIGHT_HASH, 48000, 480, 962, STATE_COUNT, WEIGHT_COUNT},
        dpdf_has_avx2, create, dpdf_model_init_state, process, owned_bytes, destroy
    };
    return &backend;
}
