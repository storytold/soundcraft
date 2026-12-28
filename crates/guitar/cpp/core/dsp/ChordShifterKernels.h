#pragma once

#include "dsp/SimdFFT.h" // GUITARFX_ARCH_* and the intrinsics headers

#include <algorithm>
#include <cmath>
#include <cstdint>

/// ChordShifter's inner loops: SSE2 on x86, NEON on arm64, scalar elsewhere.
namespace guitarfx::chordkernels
{
/// The nearest whole number, without a call into the maths library.
[[nodiscard]] inline int Nearest(double value) noexcept
{
#if defined(GUITARFX_ARCH_X86)
    return _mm_cvtsd_si32(_mm_set_sd(value));
#elif defined(GUITARFX_ARCH_ARM64)
    return static_cast<int>(vcvtnd_s64_f64(value));
#else
    return static_cast<int>(std::lrint(value));
#endif
}

/// Whether bin k of a power spectrum stands above `floor` and the two bins on either side.
[[nodiscard]] inline bool IsPeak(const float* power, int k, float floor) noexcept
{
    const float v = power[k];
    return v > floor && v >= power[k - 1] && v > power[k + 1] && v >= power[k - 2] && v > power[k + 2];
}

/// The peaks among bins k to k + 3, one bit each. Reads bins k - 2 to k + 5.
[[nodiscard]] inline unsigned FourPeaks(const float* power, int k, float floor) noexcept
{
#if defined(GUITARFX_ARCH_X86)
    const __m128 v = _mm_loadu_ps(power + k);
    const __m128 beside =
        _mm_and_ps(_mm_cmpge_ps(v, _mm_loadu_ps(power + k - 1)), _mm_cmpgt_ps(v, _mm_loadu_ps(power + k + 1)));
    const __m128 beyond =
        _mm_and_ps(_mm_cmpge_ps(v, _mm_loadu_ps(power + k - 2)), _mm_cmpgt_ps(v, _mm_loadu_ps(power + k + 2)));
    const __m128 loud = _mm_cmpgt_ps(v, _mm_set1_ps(floor));
    return static_cast<unsigned>(_mm_movemask_ps(_mm_and_ps(loud, _mm_and_ps(beside, beyond))));
#elif defined(GUITARFX_ARCH_ARM64)
    static constexpr std::uint32_t kBits[4] = {1u, 2u, 4u, 8u};
    const float32x4_t v = vld1q_f32(power + k);
    const uint32x4_t beside = vandq_u32(vcgeq_f32(v, vld1q_f32(power + k - 1)), vcgtq_f32(v, vld1q_f32(power + k + 1)));
    const uint32x4_t beyond = vandq_u32(vcgeq_f32(v, vld1q_f32(power + k - 2)), vcgtq_f32(v, vld1q_f32(power + k + 2)));
    const uint32x4_t loud = vcgtq_f32(v, vdupq_n_f32(floor));
    const uint32x4_t peak = vandq_u32(loud, vandq_u32(beside, beyond));
    return static_cast<unsigned>(vaddvq_u32(vandq_u32(peak, vld1q_u32(kBits))));
#else
    unsigned bits = 0;

    for (int i = 0; i < 4; ++i)
    {
        bits |= IsPeak(power, k + i, floor) ? 1u << i : 0u;
    }

    return bits;
#endif
}

/// Adds `count` complex bins of `in`, each turned by (cosine, sine), to `out`. Both interleaved.
inline void AddRotated(float* out, const float* in, int count, float cosine, float sine) noexcept
{
    int k = 0;
#if defined(GUITARFX_ARCH_X86)
    const __m128 c = _mm_set1_ps(cosine);
    const __m128 s = _mm_setr_ps(-sine, sine, -sine, sine);

    for (; k + 2 <= count; k += 2)
    {
        const __m128 v = _mm_loadu_ps(in + 2 * k);
        const __m128 swapped = _mm_shuffle_ps(v, v, _MM_SHUFFLE(2, 3, 0, 1));
        const __m128 turned = _mm_add_ps(_mm_mul_ps(v, c), _mm_mul_ps(swapped, s));
        _mm_storeu_ps(out + 2 * k, _mm_add_ps(_mm_loadu_ps(out + 2 * k), turned));
    }

#elif defined(GUITARFX_ARCH_ARM64)
    static constexpr float kSigns[4] = {-1.0f, 1.0f, -1.0f, 1.0f};
    const float32x4_t c = vdupq_n_f32(cosine);
    const float32x4_t s = vmulq_n_f32(vld1q_f32(kSigns), sine);

    for (; k + 2 <= count; k += 2)
    {
        const float32x4_t v = vld1q_f32(in + 2 * k);
        const float32x4_t swapped = vrev64q_f32(v);
        const float32x4_t turned = vaddq_f32(vmulq_f32(v, c), vmulq_f32(swapped, s));
        vst1q_f32(out + 2 * k, vaddq_f32(vld1q_f32(out + 2 * k), turned));
    }

#endif

    for (; k < count; ++k)
    {
        out[2 * k] += in[2 * k] * cosine - in[2 * k + 1] * sine;
        out[2 * k + 1] += in[2 * k] * sine + in[2 * k + 1] * cosine;
    }
}
} // namespace guitarfx::chordkernels
