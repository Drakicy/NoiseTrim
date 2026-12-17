#ifndef DPDF_INT8_MATRIX_H
#define DPDF_INT8_MATRIX_H
#include "internal.h"

typedef void (*dpdf_qaffine_impl)(const dpdf_qmatrix *,const float *,const float *,float *,int);
typedef void (*dpdf_qpair_impl)(const dpdf_qmatrix *,const dpdf_qmatrix *,const float *,
                               const float *,const float *,float *,float *,int);

struct dpdf_qmatrix {
    int k,n;
    int8_t *packed;
    void *packed_allocation;
    float *scale;
    int32_t *sum;
    dpdf_qaffine_impl affine;
    dpdf_qpair_impl pair;
    int (*cm64)(const dpdf_qmatrix *,const float *,const float *,float *,int);
};

enum dpdf_qisa {
    DPDF_QISA_UNSUPPORTED = -1,
    DPDF_QISA_AVX2,
    DPDF_QISA_AVX_VNNI,
    DPDF_QISA_AVX512_VNNI,
};
enum dpdf_qisa dpdf_select_qisa(void);

void dpdf_qaffine_avx2(const dpdf_qmatrix *,const float *,const float *,float *,int);
void dpdf_qaffine_pair_avx2(const dpdf_qmatrix *,const dpdf_qmatrix *,const float *,
                          const float *,const float *,float *,float *,int);
int dpdf_qaffine_cm64_vnni(const dpdf_qmatrix *,const float *,const float *,float *,int);
void dpdf_qaffine_vnni(const dpdf_qmatrix *,const float *,const float *,float *,int);
void dpdf_qaffine_pair_vnni(const dpdf_qmatrix *,const dpdf_qmatrix *,const float *,
                          const float *,const float *,float *,float *,int);
int dpdf_qaffine_cm64_avx512_vnni(const dpdf_qmatrix *,const float *,const float *,float *,int);
void dpdf_qaffine_avx512_vnni(const dpdf_qmatrix *,const float *,const float *,float *,int);
void dpdf_qaffine_pair_avx512_vnni(const dpdf_qmatrix *,const dpdf_qmatrix *,const float *,
                                 const float *,const float *,float *,float *,int);
#endif
