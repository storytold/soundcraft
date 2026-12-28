#include "dsp/nam/FusedWaveNet.h"

#include <algorithm>
#include <cstdint>
#include <stdexcept>
#include <type_traits>
#include <utility>

#include "dsp/nam/FusedWaveNetSimd.h"

// /fp:fast lets MSVC fuse the activation's d + x * x into one rounding, and it did so in some register
// tiles and not in others. Every tile must round alike, or the output depends on the block size.
#if defined(_MSC_VER) && !defined(__clang__)
    #pragma fp_contract(off)
#endif

namespace guitarfx::fusedwavenet
{
namespace
{
using namespace simd;

int RoundUp8(int n)
{
    return (n + 7) & ~7;
}

// A short copy without a call: vectors, then single floats.
GUITARFX_FWN_INLINE void CopyFloats(float* d, const float* s, int n)
{
    int f = 0;

    for (; f + 8 <= n; f += 8)
    {
        Store(d + f, Load(s + f));
    }

    for (; f < n; ++f)
    {
        d[f] = s[f];
    }
}

// A GEMM's input rows: for each tap, one row per channel, channelStride floats apart. Rows are
// taken tap-major, row t * channels + c, which is the packed weights' input order. tapBase is the
// caller's row buffer, with room for taps * channels pointers: Gemm lists a single tap's rows in it.
struct Rows
{
    const float** tapBase;
    int taps = 1;
    int channels = 1;
    std::ptrdiff_t channelStride = 0;
};

// Frames per channel and alignment in bytes of LayerRun::scratch: the widest tile's activations.
constexpr int kScratchFrames = 24;
constexpr std::size_t kScratchAlign = 32;

// The buffers one layer runs over. Rows are channel-major; strides are in floats.
struct LayerRun
{
    const float** taps = nullptr;      // from Ring::TapBases
    std::ptrdiff_t ringStride = 0;     // between channel rows, in taps and in residualIn
    const float* condition = nullptr;  // one row
    float* head = nullptr;             // rows summed into
    std::ptrdiff_t headStride = 0;     //
    const float* residualIn = nullptr; // the residual stream
    float* residualOut = nullptr;      // where it goes with this layer added, or null to skip that
    std::ptrdiff_t residualOutStride = 0;
    float* scratch = nullptr; // channels * kScratchFrames floats
    int padded = 0;           // frames, a multiple of 8
};

// A tap of only a few channels makes too short an inner loop, so a GEMM over fewer channels than
// this takes every row as a tap of its own.
constexpr int kMinTapChannels = 4;

// How many rows of each tap a caller lists: all of them when they become taps of their own.
int ListedChannels(int channels)
{
    return channels < kMinTapChannels ? channels : 1;
}

// The Rows for taps listed with ListedChannels(channels) rows each.
Rows ListedRows(const float** rows, int taps, int channels, std::ptrdiff_t channelStride)
{
    if (channels < kMinTapChannels)
    {
        return Rows{rows, taps * channels, 1, 0};
    }

    return Rows{rows, taps, channels, channelStride};
}

int NextPow2(int v)
{
    int p = 1;

    while (p < v)
    {
        p <<= 1;
    }

    return p;
}

// bias[o] + sum_i W[i][o] * in[i][f], plus a row of its own per output where Start adds one, for one
// tile of OT outputs x FT 8-frame vectors. Finish takes each output's row from the registers. W is
// input-major: the nout weights for input i are contiguous. Each output sums its inputs in the
// same order whatever the tile, so every tile gives the same bits.
//
// The tile names its accumulators, one row of up to three vectors per output. Held in an array
// under loops, they stay in registers only where the compiler unrolls the loops and promotes the
// array. MSVC 19.5x on x64 does. MSVC 19.4x on x64 keeps the output loop, and loads and stores each
// accumulator around every multiply-add (2.5x slower). MSVC's ARM64 back end keeps them in
// registers but also stores every one back to the stack on every input (12 stores per 24
// multiply-adds). The arithmetic and its order are the array version's, so the bits are the same.
template <int FT> GUITARFX_FWN_INLINE void RowInit(V8& a0, V8& a1, V8& a2, const float* bias, int o)
{
    const V8 b = bias != nullptr ? Set1(bias[o]) : Set1(0.0f);
    a0 = b;

    if constexpr (FT > 1)
    {
        a1 = b;
    }

    if constexpr (FT > 2)
    {
        a2 = b;
    }
}

#if defined(GUITARFX_FWN_NEON)
// One output's row += its weight, lane L of w, times the inputs. A 4-output tile takes its four
// weights in one register this way (FmaLane).
template <int FT, int L> GUITARFX_FWN_INLINE void RowFma(V8& a0, V8& a1, V8& a2, float32x4_t w, V8 x0, V8 x1, V8 x2)
{
    a0 = FmaLane<L>(w, x0, a0);

    if constexpr (FT > 1)
    {
        a1 = FmaLane<L>(w, x1, a1);
    }

    if constexpr (FT > 2)
    {
        a2 = FmaLane<L>(w, x2, a2);
    }
}
#else
// One output's row += its weight, broadcast from *w, times the inputs.
template <int FT> GUITARFX_FWN_INLINE void RowFma(V8& a0, V8& a1, V8& a2, const float* w, V8 x0, V8 x1, V8 x2)
{
    const V8 wv = Broadcast(w);
    a0 = Fma(wv, x0, a0);

    if constexpr (FT > 1)
    {
        a1 = Fma(wv, x1, a1);
    }

    if constexpr (FT > 2)
    {
        a2 = Fma(wv, x2, a2);
    }
}
#endif

template <int FT> GUITARFX_FWN_INLINE void RowStore(float* outRow, V8 a0, V8 a1, V8 a2)
{
    Store(outRow, a0);

    if constexpr (FT > 1)
    {
        Store(outRow + 8, a1);
    }

    if constexpr (FT > 2)
    {
        Store(outRow + 16, a2);
    }
}

// An output's row starts at its bias.
struct FromBias
{
    const float* bias; // null for none

    template <int FT> GUITARFX_FWN_INLINE void Row(int o, V8& a0, V8& a1, V8& a2) const
    {
        RowInit<FT>(a0, a1, a2, bias, o);
    }
};

// An output's row starts at its row of the residual stream, plus its bias.
struct FromRows
{
    const float* bias;
    const float* from; // output 0, at the tile's first frame
    std::ptrdiff_t stride;

    template <int FT> GUITARFX_FWN_INLINE void Row(int o, V8& a0, V8& a1, V8& a2) const
    {
        const V8 b = Set1(bias[o]);
        const float* const row = from + o * stride;
        a0 = Add(Load(row), b);

        if constexpr (FT > 1)
        {
            a1 = Add(Load(row + 8), b);
        }

        if constexpr (FT > 2)
        {
            a2 = Add(Load(row + 16), b);
        }
    }
};

// A finished row goes to memory as it is.
struct StoreRows
{
    float* out; // output 0, at the tile's first frame
    std::ptrdiff_t stride;

    template <int FT> GUITARFX_FWN_INLINE void Row(int o, V8 a0, V8 a1, V8 a2) const
    {
        RowStore<FT>(out + o * stride, a0, a1, a2);
    }
};

// A finished conv row takes the mixin and the activation while it is still in registers, then goes to
// the head sum and to z, where the layer1x1 reads it.
template <Activation A> struct ActivateRows
{
    const float* mixin;
    const float* condition; // the tile's first frame, as z and head are
    V8 slope;
    float* z;
    float* head;
    std::ptrdiff_t headStride;

    template <int FT> GUITARFX_FWN_INLINE void Row(int o, V8 a0, V8 a1, V8 a2) const
    {
        const V8 mix = Set1(mixin[o]);
        float* const zRow = z + o * static_cast<std::ptrdiff_t>(kScratchFrames);
        float* const headRow = head + o * headStride;
        Finish(mix, a0, 0, zRow, headRow);

        if constexpr (FT > 1)
        {
            Finish(mix, a1, 8, zRow, headRow);
        }

        if constexpr (FT > 2)
        {
            Finish(mix, a2, 16, zRow, headRow);
        }
    }

    GUITARFX_FWN_INLINE void Finish(V8 mix, V8 a, int f, float* zRow, float* headRow) const
    {
        a = Fma(mix, Load(condition + f), a);
        a = A == Activation::Tanh ? FastTanh(a) : LeakyRelu(a, slope);
        Store(zRow + f, a);
        Store(headRow + f, Add(Load(headRow + f), a));
    }
};

// inFrame: the tile's first frame in the input rows. Start and Finish begin at the tile's own.
template <int OT, int FT, bool Flat, class Start, class Finish>
GUITARFX_FWN_INLINE void GemmTile(const float* weights, int nout, Rows in, int inFrame, int o0, const Start& start,
                                  const Finish& finish)
{
    static_assert(OT >= 1 && OT <= 4 && FT >= 1 && FT <= 3, "the named rows cover 4 x 3");
    V8 a00, a01, a02, a10, a11, a12, a20, a21, a22, a30, a31, a32;

    start.template Row<FT>(o0, a00, a01, a02);

    if constexpr (OT > 1)
    {
        start.template Row<FT>(o0 + 1, a10, a11, a12);
    }

    if constexpr (OT > 2)
    {
        start.template Row<FT>(o0 + 2, a20, a21, a22);
    }

    if constexpr (OT > 3)
    {
        start.template Row<FT>(o0 + 3, a30, a31, a32);
    }

    const float* w = weights + o0;

    const int channels = Flat ? 1 : in.channels;

    for (int t = 0; t < in.taps; ++t)
    {
        const float* x = in.tapBase[t] + inFrame;

        for (int c = 0; c < channels; ++c, x += in.channelStride, w += nout)
        {
            const V8 x0 = Load(x);
            V8 x1 = x0;
            V8 x2 = x0;

            if constexpr (FT > 1)
            {
                x1 = Load(x + 8);
            }

            if constexpr (FT > 2)
            {
                x2 = Load(x + 16);
            }

#if defined(GUITARFX_FWN_NEON)

            if constexpr (OT == 4)
            {
                const float32x4_t w4 = vld1q_f32(w);
                RowFma<FT, 0>(a00, a01, a02, w4, x0, x1, x2);
                RowFma<FT, 1>(a10, a11, a12, w4, x0, x1, x2);
                RowFma<FT, 2>(a20, a21, a22, w4, x0, x1, x2);
                RowFma<FT, 3>(a30, a31, a32, w4, x0, x1, x2);
            }
            else
            {
                RowFma<FT, 0>(a00, a01, a02, vld1q_dup_f32(w), x0, x1, x2);

                if constexpr (OT > 1)
                {
                    RowFma<FT, 0>(a10, a11, a12, vld1q_dup_f32(w + 1), x0, x1, x2);
                }

                if constexpr (OT > 2)
                {
                    RowFma<FT, 0>(a20, a21, a22, vld1q_dup_f32(w + 2), x0, x1, x2);
                }
            }

#else
            RowFma<FT>(a00, a01, a02, w, x0, x1, x2);

            if constexpr (OT > 1)
            {
                RowFma<FT>(a10, a11, a12, w + 1, x0, x1, x2);
            }

            if constexpr (OT > 2)
            {
                RowFma<FT>(a20, a21, a22, w + 2, x0, x1, x2);
            }

            if constexpr (OT > 3)
            {
                RowFma<FT>(a30, a31, a32, w + 3, x0, x1, x2);
            }

#endif
        }
    }

    finish.template Row<FT>(o0, a00, a01, a02);

    if constexpr (OT > 1)
    {
        finish.template Row<FT>(o0 + 1, a10, a11, a12);
    }

    if constexpr (OT > 2)
    {
        finish.template Row<FT>(o0 + 2, a20, a21, a22);
    }

    if constexpr (OT > 3)
    {
        finish.template Row<FT>(o0 + 3, a30, a31, a32);
    }
}

// Every output of one tile of frames. The rows come by value: behind a reference, MSVC reloads them
// from memory for every tap.
template <int FT, bool Flat, class Start, class Finish>
GUITARFX_FWN_INLINE void GemmFrames(const float* weights, int nout, Rows in, int inFrame, const Start& start,
                                    const Finish& finish)
{
    int o0 = 0;

    for (; o0 + kTileOutputs <= nout; o0 += kTileOutputs)
    {
        GemmTile<kTileOutputs, FT, Flat>(weights, nout, in, inFrame, o0, start, finish);
    }

    // Three outputs left go as one tile: as 2 + 1 they read every input twice, and the 1-output
    // tile's three accumulators cover less than half of the multiply-add latency.
    if (nout - o0 == 3)
    {
        GemmTile<3, FT, Flat>(weights, nout, in, inFrame, o0, start, finish);
    }
    else if (nout - o0 == 2)
    {
        GemmTile<2, FT, Flat>(weights, nout, in, inFrame, o0, start, finish);
    }
    else if (nout - o0 == 1)
    {
        GemmTile<1, FT, Flat>(weights, nout, in, inFrame, o0, start, finish);
    }
}

// Splits padded frames (a multiple of 8) into tiles of FTW 8-frame vectors or fewer, and calls
// tile(std::integral_constant<int, vectors>, first frame) for each.
template <int FTW, class Tile> GUITARFX_FWN_INLINE void ForFrameTiles(int padded, const Tile& tile)
{
    int f0 = 0;
    int wide = padded / (8 * FTW);

    // Never end on a lone 8-frame vector: its tile has too few independent accumulators to cover
    // the multiply-add latency, and ran at about half speed. 24 + 8 becomes 16 + 16.
    if (FTW > 2 && wide > 0 && padded - wide * 8 * FTW == 8)
    {
        --wide;
    }

    for (; f0 < wide * 8 * FTW; f0 += 8 * FTW)
    {
        tile(std::integral_constant<int, FTW>{}, f0);
    }

    if constexpr (FTW > 2)
    {
        for (; f0 + 16 <= padded; f0 += 16)
        {
            tile(std::integral_constant<int, 2>{}, f0);
        }
    }

    for (; f0 < padded; f0 += 8)
    {
        tile(std::integral_constant<int, 1>{}, f0);
    }
}

template <int FTW, bool Flat>
void GemmOver(const float* weights, int nout, const float* bias, const Rows& in, float* out, std::ptrdiff_t outStride,
              int padded)
{
    ForFrameTiles<FTW>(padded, [&](auto vectors, int f0) {
        GemmFrames<decltype(vectors)::value, Flat>(weights, nout, in, f0, FromBias{bias},
                                                   StoreRows{out + f0, outStride});
    });
}

// A matrix times input rows (see Rows), over padded frames (a multiple of 8). A dilated conv
// passes its taps' rows in a ring, from Ring::TapBases.
void Gemm(const float* weights, int nout, const float* bias, Rows in, float* out, std::ptrdiff_t outStride, int padded)
{
    // A single tap of a few channels (see kMinTapChannels): list its rows in place.
    if (in.taps == 1 && in.channels > 1 && in.channels < kMinTapChannels)
    {
        const float* const base = in.tapBase[0];

        for (int c = 1; c < in.channels; ++c)
        {
            in.tapBase[c] = base + c * in.channelStride;
        }

        in = ListedRows(in.tapBase, 1, in.channels, in.channelStride);
    }

    // Fewer outputs than a full tile leave registers free for kNarrowVectors frame vectors.
    if (in.channels == 1)
    {
        if (nout < kTileOutputs)
        {
            GemmOver<kNarrowVectors, true>(weights, nout, bias, in, out, outStride, padded);
        }
        else
        {
            GemmOver<kTileVectors, true>(weights, nout, bias, in, out, outStride, padded);
        }
    }
    else if (nout < kTileOutputs)
    {
        GemmOver<kNarrowVectors, false>(weights, nout, bias, in, out, outStride, padded);
    }
    else
    {
        GemmOver<kTileVectors, false>(weights, nout, bias, in, out, outStride, padded);
    }
}

// ---------------------------------------------------------------- layers
// One layer, a tile of frames at a time: every channel's conv, mixin, activation and head sum, then
// the layer1x1 residual from the tile's activations, which are still in L1. The residual comes from
// this layer's ring and goes straight into the next one's.
// Flat: few enough channels that every row is a tap of its own (see kMinTapChannels).
template <int FTW, bool Flat, Activation A> void LayerOver(const Layer& layer, int channels, const LayerRun& run)
{
    const V8 slope = Set1(layer.slope);
    const float* zRows[kMinTapChannels];

    for (int c = 0; c < (Flat ? channels : 1); ++c)
    {
        zRows[c] = run.scratch + c * kScratchFrames;
    }

    ForFrameTiles<FTW>(run.padded, [&](auto vectors, int f0) {
        constexpr int FT = decltype(vectors)::value;
        const int n = channels; // inputs and outputs, a local so that MSVC sees both are the same
        const Rows taps =
            Flat ? Rows{run.taps, layer.kernelSize * n, 1, 0} : Rows{run.taps, layer.kernelSize, n, run.ringStride};
        GemmFrames<FT, Flat>(
            layer.conv.data(), n, taps, f0, FromBias{layer.convBias.data()},
            ActivateRows<A>{layer.mixin.data(), run.condition + f0, slope, run.scratch, run.head + f0, run.headStride});

        if (run.residualOut != nullptr)
        {
            const Rows z = Flat ? Rows{zRows, n, 1, 0} : Rows{zRows, 1, n, kScratchFrames};
            GemmFrames<FT, Flat>(layer.layer1x1.data(), n, z, 0,
                                 FromRows{layer.layer1x1Bias.data(), run.residualIn + f0, run.ringStride},
                                 StoreRows{run.residualOut + f0, run.residualOutStride});
        }
    });
}

template <Activation A> void RunLayer(const Layer& layer, int channels, const LayerRun& run)
{
    if (channels < kMinTapChannels)
    {
        LayerOver<kNarrowVectors, true, A>(layer, channels, run);
    }
    else
    {
        LayerOver<kTileVectors, false, A>(layer, channels, run);
    }
}

// ---------------------------------------------------------------- narrow layers
// A layer of an array with fewer channels than a full tile has outputs goes further: every channel's
// activation stays in a register until the layer1x1 residual has read it too. As separate products
// over buffers, such a layer spent about half its time outside the conv. Each value is computed by the same operations
// in the same order as the products compute it, so the bits are the same.
//
// The conv takes a tap's C rows written out, one tap per pass, on clang and GCC. MSVC 19.5x then
// loads all C rows' inputs and weights before the first multiply-add, which takes 27 registers,
// and keeps every accumulator on the stack; it gets one row per pass from a list of every row.
#if defined(_MSC_VER) && !defined(__clang__)
    #define GUITARFX_FWN_NARROW_LISTED 1
#endif

// One input row of a conv into every output's accumulators: w holds the row's C output weights.
template <int FT> GUITARFX_FWN_INLINE void RowFmaAt(V8& a0, V8& a1, V8& a2, const float* w, V8 x0, V8 x1, V8 x2)
{
#if defined(GUITARFX_FWN_NEON)
    RowFma<FT, 0>(a0, a1, a2, vld1q_dup_f32(w), x0, x1, x2);
#else
    RowFma<FT>(a0, a1, a2, w, x0, x1, x2);
#endif
}

template <int C, int FT>
GUITARFX_FWN_INLINE void NarrowConvRow(V8& a00, V8& a01, V8& a02, V8& a10, V8& a11, V8& a12, V8& a20, V8& a21, V8& a22,
                                       const float* w, const float* x)
{
    const V8 x0 = Load(x);
    V8 x1 = x0;
    V8 x2 = x0;

    if constexpr (FT > 1)
    {
        x1 = Load(x + 8);
    }

    if constexpr (FT > 2)
    {
        x2 = Load(x + 16);
    }

    RowFmaAt<FT>(a00, a01, a02, w, x0, x1, x2);

    if constexpr (C > 1)
    {
        RowFmaAt<FT>(a10, a11, a12, w + 1, x0, x1, x2);
    }

    if constexpr (C > 2)
    {
        RowFmaAt<FT>(a20, a21, a22, w + 2, x0, x1, x2);
    }
}

// One channel's row: mixin, LeakyReLU, and the sum into the head's row.
template <int FT>
GUITARFX_FWN_INLINE void NarrowActivate(V8& a0, V8& a1, V8& a2, float mixin, V8 slope, V8 c0, V8 c1, V8 c2, float* head)
{
    const V8 mix = Set1(mixin);
    a0 = LeakyRelu(Fma(mix, c0, a0), slope);
    Store(head, Add(Load(head), a0));

    if constexpr (FT > 1)
    {
        a1 = LeakyRelu(Fma(mix, c1, a1), slope);
        Store(head + 8, Add(Load(head + 8), a1));
    }

    if constexpr (FT > 2)
    {
        a2 = LeakyRelu(Fma(mix, c2, a2), slope);
        Store(head + 16, Add(Load(head + 16), a2));
    }
}

// One channel of the residual stream plus its layer1x1 bias and its weight for each activation.
template <int C, int FT>
GUITARFX_FWN_INLINE void NarrowResidual(const float* w, const float* bias, int o, const float* from, float* to,
                                        const V8& a00, const V8& a01, const V8& a02, const V8& a10, const V8& a11,
                                        const V8& a12, const V8& a20, const V8& a21, const V8& a22)
{
    V8 r0, r1, r2;
    FromRows{bias, from, 0}.Row<FT>(o, r0, r1, r2);
    RowFmaAt<FT>(r0, r1, r2, w + o, a00, FT > 1 ? a01 : a00, FT > 2 ? a02 : a00);

    if constexpr (C > 1)
    {
        RowFmaAt<FT>(r0, r1, r2, w + C + o, a10, FT > 1 ? a11 : a10, FT > 2 ? a12 : a10);
    }

    if constexpr (C > 2)
    {
        RowFmaAt<FT>(r0, r1, r2, w + 2 * C + o, a20, FT > 1 ? a21 : a20, FT > 2 ? a22 : a20);
    }

    RowStore<FT>(to, r0, r1, r2);
}

// The accumulators are left uninitialised and go to NarrowResidual by reference: zeroed and passed
// by value, MSVC 19.5x stored every one to the stack after every multiply-add of the conv.
template <int C, int FT>
GUITARFX_FWN_INLINE void NarrowLayerTile(const Layer& layer, const LayerRun& run, V8 slope, int f0)
{
    static_assert(C >= 1 && C <= 3 && FT >= 1 && FT <= 3, "the named rows cover 3 x 3");
    V8 a00, a01, a02, a10, a11, a12, a20, a21, a22;
    const float* const bias = layer.convBias.data();
    RowInit<FT>(a00, a01, a02, bias, 0);

    if constexpr (C > 1)
    {
        RowInit<FT>(a10, a11, a12, bias, 1);
    }

    if constexpr (C > 2)
    {
        RowInit<FT>(a20, a21, a22, bias, 2);
    }

    const float* w = layer.conv.data();
    const float* const* const tap = run.taps;
    const int taps = layer.kernelSize;

#if defined(GUITARFX_FWN_NARROW_LISTED)
    // One row per pass, from a list of every tap's every channel.
    const int rows = taps * C;

    for (int r = 0; r < rows; ++r, w += C)
    {
        NarrowConvRow<C, FT>(a00, a01, a02, a10, a11, a12, a20, a21, a22, w, tap[r] + f0);
    }

#else

    for (int t = 0; t < taps; ++t, w += C * C)
    {
        const float* x = tap[t] + f0;
        NarrowConvRow<C, FT>(a00, a01, a02, a10, a11, a12, a20, a21, a22, w, x);

        if constexpr (C > 1)
        {
            NarrowConvRow<C, FT>(a00, a01, a02, a10, a11, a12, a20, a21, a22, w + C, x + run.ringStride);
        }

        if constexpr (C > 2)
        {
            NarrowConvRow<C, FT>(a00, a01, a02, a10, a11, a12, a20, a21, a22, w + 2 * C, x + 2 * run.ringStride);
        }
    }

#endif

    const float* const condition = run.condition + f0;
    const V8 c0 = Load(condition);
    V8 c1 = c0;
    V8 c2 = c0;

    if constexpr (FT > 1)
    {
        c1 = Load(condition + 8);
    }

    if constexpr (FT > 2)
    {
        c2 = Load(condition + 16);
    }

    const float* const mixin = layer.mixin.data();
    float* const head = run.head + f0;
    NarrowActivate<FT>(a00, a01, a02, mixin[0], slope, c0, c1, c2, head);

    if constexpr (C > 1)
    {
        NarrowActivate<FT>(a10, a11, a12, mixin[1], slope, c0, c1, c2, head + run.headStride);
    }

    if constexpr (C > 2)
    {
        NarrowActivate<FT>(a20, a21, a22, mixin[2], slope, c0, c1, c2, head + 2 * run.headStride);
    }

    if (run.residualOut == nullptr)
    {
        return;
    }

    const float* const from = run.residualIn + f0;
    float* const to = run.residualOut + f0;
    const float* const w1 = layer.layer1x1.data();
    const float* const b1 = layer.layer1x1Bias.data();
    NarrowResidual<C, FT>(w1, b1, 0, from, to, a00, a01, a02, a10, a11, a12, a20, a21, a22);

    if constexpr (C > 1)
    {
        NarrowResidual<C, FT>(w1, b1, 1, from + run.ringStride, to + run.residualOutStride, a00, a01, a02, a10, a11,
                              a12, a20, a21, a22);
    }

    if constexpr (C > 2)
    {
        NarrowResidual<C, FT>(w1, b1, 2, from + 2 * run.ringStride, to + 2 * run.residualOutStride, a00, a01, a02, a10,
                              a11, a12, a20, a21, a22);
    }
}

template <int C> void NarrowLayer(const Layer& layer, const LayerRun& run)
{
    const V8 slope = Set1(layer.slope);
    ForFrameTiles<kNarrowVectors>(
        run.padded, [&](auto vectors, int f0) { NarrowLayerTile<C, decltype(vectors)::value>(layer, run, slope, f0); });
}

// How many rows of each tap a narrow layer's caller lists.
constexpr int kNarrowListedChannels =
#if defined(GUITARFX_FWN_NARROW_LISTED)
    3;
#else
    1;
#endif
} // namespace

bool IsAvailable() noexcept
{
#if defined(GUITARFX_FWN_AVX2) || defined(GUITARFX_FWN_SSE)
    return true;
#elif defined(GUITARFX_FWN_NEON) && defined(GUITARFX_FWN_NEON_ENABLED)
    // GUITARFX_FUSED_WAVENET_NEON in CMake, on by default.
    return true;
#else
    return false;
#endif
}

const char* KernelName() noexcept
{
#if defined(GUITARFX_FWN_AVX2)
    return "AVX2";
#elif defined(GUITARFX_FWN_SSE)
    return "SSE";
#elif defined(GUITARFX_FWN_NEON) && defined(GUITARFX_FWN_NEON_ENABLED)
    return "NEON";
#else
    return "none";
#endif
}

// ---------------------------------------------------------------- rings
void FusedWaveNet::Ring::Allocate(int rows, int lookback, int paddedMax)
{
    size = NextPow2(lookback + paddedMax);
    mask = size - 1;
    rowStride = size + paddedMax;
    history.assign(static_cast<std::size_t>(rows) * static_cast<std::size_t>(rowStride), 0.0f);
    writePos = 0;
}

void FusedWaveNet::Ring::Mirror(int rows, int frames, int paddedMax)
{
    // All padded frames were written in one straight run from writePos; the row's mirror tail makes
    // room (rowStride = size + paddedMax). The columns past `frames` are the oldest history, which
    // nothing reads again before the next write replaces it: a tap that reaches them is feeding a
    // padded lane. Here the two copies are squared for the real frames only: frames that ran past
    // size into the mirror go back to the front, and frames written in the first paddedMax columns go
    // to the mirror.
    const int overflow = writePos + frames - size;
    const int mirrored = std::min(writePos + frames, paddedMax) - writePos;

    if (overflow <= 0 && mirrored <= 0)
    {
        return;
    }

    for (int c = 0; c < rows; ++c)
    {
        float* row = history.data() + static_cast<std::size_t>(c) * rowStride;

        if (overflow > 0)
        {
            CopyFloats(row, row + size, overflow);
        }

        if (mirrored > 0)
        {
            CopyFloats(row + size + writePos, row + writePos, mirrored);
        }
    }
}

// Every column of each row set to the first frame written: the history of a constant input.
void FusedWaveNet::Ring::FillFromWritten(int rows)
{
    for (int c = 0; c < rows; ++c)
    {
        float* row = history.data() + static_cast<std::size_t>(c) * rowStride;
        std::fill_n(row, rowStride, float(row[writePos]));
    }
}

// The first `channels` rows of each tap of a causal K-tap conv at this dilation, tap-major: tap k
// reads (K - 1 - k) * dilation frames back. With channels = 1 that is one base per tap, and the
// GEMM finds channel c rowStride * c further on.
void FusedWaveNet::Ring::TapBases(const float** bases, int kernelSize, int dilation, int channels) const
{
    for (int k = 0; k < kernelSize; ++k)
    {
        const float* base = history.data() + ((writePos - (kernelSize - 1 - k) * dilation) & mask);

        for (int c = 0; c < channels; ++c, base += rowStride)
        {
            *bases++ = base;
        }
    }
}

// ---------------------------------------------------------------- FusedWaveNet
FusedWaveNet::FusedWaveNet(std::shared_ptr<const Weights> weights, double expectedSampleRate)
    : ::nam::DSP(1, 1, expectedSampleRate), mWeights(std::move(weights))
{
    if (!mWeights || mWeights->arrays.empty())
    {
        throw std::invalid_argument("FusedWaveNet: no weights");
    }

    mArrays.resize(mWeights->arrays.size());

    for (std::size_t a = 0; a < mArrays.size(); ++a)
    {
        mArrays[a].layers.resize(mWeights->arrays[a].layers.size());
    }

    UpdateDilations();
}

void FusedWaveNet::UpdateDilations()
{
    // As the NAM core's WaveNet counts it: one sample, plus every layer's and head's lookback.
    mPrewarmSamples = 1;

    for (std::size_t a = 0; a < mArrays.size(); ++a)
    {
        const LayerArray& weights = mWeights->arrays[a];

        for (std::size_t l = 0; l < weights.layers.size(); ++l)
        {
            LayerState& state = mArrays[a].layers[l];
            state.dilation = weights.layers[l].dilation * mTimeScale;
            state.lookback = (weights.layers[l].kernelSize - 1) * state.dilation;
            mPrewarmSamples += state.lookback;
        }

        mPrewarmSamples += (weights.headKernelSize - 1) * mTimeScale;
    }
}

void FusedWaveNet::SetTimeScale(const int scale)
{
    mTimeScale = std::max(1, scale);
    UpdateDilations();

    if (mMaxFrames > 0)
    {
        SetMaxBufferSize(GetMaxBufferSize());
    }
}

void FusedWaveNet::SetMaxBufferSize(const int maxBufferSize)
{
    ::nam::DSP::SetMaxBufferSize(maxBufferSize);
    mMaxFrames = std::clamp(maxBufferSize, 1, kChunkFrames);
    mPaddedMax = RoundUp8(mMaxFrames);
    const auto stride = static_cast<std::size_t>(mPaddedMax);
    mCondition.assign(stride, 0.0f);
    std::size_t maxRows = 1;
    std::size_t maxChannels = 1;

    for (std::size_t a = 0; a < mArrays.size(); ++a)
    {
        const LayerArray& weights = mWeights->arrays[a];
        ArrayState& state = mArrays[a];
        const auto channels = static_cast<std::size_t>(weights.channels);
        state.residual.assign(channels * stride, 0.0f);
        state.headSum.assign(channels * stride, 0.0f);
        state.headOut.assign(static_cast<std::size_t>(weights.headSize) * stride, 0.0f);

        for (std::size_t l = 0; l < weights.layers.size(); ++l)
        {
            state.layers[l].ring.Allocate(weights.channels, state.layers[l].lookback, mPaddedMax);
            maxRows = std::max(maxRows, static_cast<std::size_t>(weights.layers[l].kernelSize) * channels);
        }

        if (weights.headKernelSize > 1)
        {
            state.headRing.Allocate(weights.channels, (weights.headKernelSize - 1) * mTimeScale, mPaddedMax);
        }

        maxRows = std::max(maxRows, static_cast<std::size_t>(weights.headKernelSize) * channels);
        maxRows = std::max(maxRows, std::max(channels, static_cast<std::size_t>(weights.inputSize)));
        maxChannels = std::max(maxChannels, channels);
    }

    mRows.assign(maxRows, nullptr);
    mScratch.assign(maxChannels * kScratchFrames + kScratchAlign / sizeof(float), 0.0f);
}

void FusedWaveNet::process(NAM_SAMPLE** input, NAM_SAMPLE** output, const int numFrames)
{
    if (mMaxFrames <= 0)
    {
        // Never prepared. Build() prewarms every model it returns, so this is a caller's bug;
        // silence beats allocating here.
        std::fill_n(output[0], std::max(0, numFrames), static_cast<NAM_SAMPLE>(0));
        return;
    }

    for (int done = 0; done < numFrames;)
    {
        const int frames = std::min(numFrames - done, mMaxFrames);
        ProcessChunk(input[0] + done, output[0] + done, frames, false);
        done += frames;
    }
}

void FusedWaveNet::prewarm()
{
    if (mMaxFrames == 0)
    {
        SetMaxBufferSize(64);
    }

    NAM_SAMPLE zeros[8] = {};
    NAM_SAMPLE sink[8];
    ProcessChunk(zeros, sink, std::min(8, mMaxFrames), true);
}

void FusedWaveNet::PrewarmByRunning()
{
    SetMaxBufferSize(mMaxFrames == 0 ? 64 : GetMaxBufferSize());
    const int block = std::max(GetMaxBufferSize(), 1);
    std::vector<NAM_SAMPLE> zeros(static_cast<std::size_t>(block), static_cast<NAM_SAMPLE>(0));
    std::vector<NAM_SAMPLE> sink(static_cast<std::size_t>(block));
    NAM_SAMPLE* in[1] = {zeros.data()};
    NAM_SAMPLE* out[1] = {sink.data()};

    for (int done = 0; done < mPrewarmSamples; done += block)
    {
        process(in, out, block);
    }
}

std::unique_ptr<::nam::DSP> FusedWaveNet::CloneForPhase() const
{
    auto clone = std::make_unique<FusedWaveNet>(mWeights, mExpectedSampleRate);
    clone->SetTimeScale(mTimeScale);
    return clone;
}

// One array's layers. The residual stream starts in the first layer's ring and goes from each layer's
// ring straight into the next one's, so no layer copies it. The last layer's goes to state.residual for
// the next array, and is not computed in the last array, where nothing reads it. The head sum is added
// up in the rows at head.
void FusedWaveNet::RunLayers(const LayerArray& weights, ArrayState& state, float* head, const int headStride,
                             const int frames, const bool prime, const bool lastArray)
{
    const int channels = weights.channels;
    const auto unaligned = reinterpret_cast<std::uintptr_t>(mScratch.data());

    LayerRun run;
    run.taps = mRows.data();
    run.condition = mCondition.data();
    run.head = head;
    run.headStride = headStride;
    run.padded = RoundUp8(frames);
    run.scratch = reinterpret_cast<float*>((unaligned + kScratchAlign - 1) & ~(kScratchAlign - 1));

    for (std::size_t l = 0; l < weights.layers.size(); ++l)
    {
        const Layer& layer = weights.layers[l];
        Ring& ring = state.layers[l].ring;

        if (prime)
        {
            ring.FillFromWritten(channels);
        }

        ring.Mirror(channels, frames, mPaddedMax);
        run.ringStride = ring.rowStride;
        run.residualIn = ring.WriteRow();

        if (l + 1 < weights.layers.size())
        {
            Ring& next = state.layers[l + 1].ring;
            run.residualOut = next.WriteRow();
            run.residualOutStride = next.rowStride;
        }
        else
        {
            run.residualOut = lastArray ? nullptr : state.residual.data();
            run.residualOutStride = mPaddedMax;
        }

        const bool narrow = channels == 3 && layer.activation == Activation::LeakyRelu;
        const int listed = narrow ? kNarrowListedChannels : ListedChannels(channels);
        ring.TapBases(run.taps, layer.kernelSize, state.layers[l].dilation, listed);

        if (narrow)
        {
            NarrowLayer<3>(layer, run);
        }
        else if (layer.activation == Activation::Tanh)
        {
            RunLayer<Activation::Tanh>(layer, channels, run);
        }
        else
        {
            RunLayer<Activation::LeakyRelu>(layer, channels, run);
        }

        ring.Advance(frames);
    }
}

void FusedWaveNet::ProcessChunk(const NAM_SAMPLE* input, NAM_SAMPLE* output, const int frames, const bool prime)
{
    const int padded = RoundUp8(frames);
    const int stride = mPaddedMax;

    for (int f = 0; f < frames; ++f)
    {
        mCondition[static_cast<std::size_t>(f)] = static_cast<float>(input[f]);
    }

    std::fill(mCondition.begin() + frames, mCondition.begin() + padded, 0.0f);
    const float** rows = mRows.data();
    const ArrayState* previous = nullptr;

    for (std::size_t a = 0; a < mArrays.size(); ++a)
    {
        const LayerArray& weights = mWeights->arrays[a];
        ArrayState& state = mArrays[a];
        const int channels = weights.channels;

        // Rechannel the input, or the previous array's residual stream, into the first layer's ring.
        Ring& firstRing = state.layers.front().ring;
        rows[0] = previous == nullptr ? mCondition.data() : previous->residual.data();
        Gemm(weights.rechannel.data(), channels, nullptr, Rows{rows, 1, weights.inputSize, stride},
             firstRing.WriteRow(), firstRing.rowStride, padded);

        // The head sum starts at zero, or at the previous array's head output. A head of more than one
        // tap reads it from a ring, so it is added up there.
        const bool headHistory = weights.headKernelSize > 1;
        float* const head = headHistory ? state.headRing.WriteRow() : state.headSum.data();
        const int headStride = headHistory ? state.headRing.rowStride : stride;

        for (int c = 0; c < channels; ++c)
        {
            float* const row = head + static_cast<std::ptrdiff_t>(c) * headStride;

            if (previous == nullptr)
            {
                std::fill_n(row, padded, 0.0f);
            }
            else
            {
                CopyFloats(row, previous->headOut.data() + static_cast<std::ptrdiff_t>(c) * stride, padded);
            }
        }

        RunLayers(weights, state, head, headStride, frames, prime, a + 1 == mArrays.size());

        // Head rechannel, channels -> head size: a causal conv when the head has more than one tap.
        if (headHistory)
        {
            if (prime)
            {
                state.headRing.FillFromWritten(channels);
            }

            state.headRing.Mirror(channels, frames, mPaddedMax);
            state.headRing.TapBases(rows, weights.headKernelSize, mTimeScale, ListedChannels(channels));
        }
        else
        {
            rows[0] = head;
        }

        const Rows headRows = headHistory ? ListedRows(rows, weights.headKernelSize, channels, headStride)
                                          : Rows{rows, 1, channels, headStride};
        Gemm(weights.head.data(), weights.headSize, weights.hasHeadBias ? weights.headBias.data() : nullptr, headRows,
             state.headOut.data(), stride, padded);

        if (headHistory)
        {
            state.headRing.Advance(frames);
        }

        previous = &state;
    }

    const float* y = previous->headOut.data();
    const float headScale = mWeights->headScale;

    for (int f = 0; f < frames; ++f)
    {
        output[f] = static_cast<NAM_SAMPLE>(headScale * y[f]);
    }
}

// ---------------------------------------------------------------- FusedContainer
FusedContainer::FusedContainer(std::vector<Submodel> submodels, const double expectedSampleRate)
    : ::nam::DSP(1, 1, expectedSampleRate), mSubmodels(std::move(submodels))
{
    if (mSubmodels.empty())
    {
        throw std::invalid_argument("FusedContainer: no submodels");
    }

    // Full size, the last submodel, until SetSlimmableSize says otherwise.
    mActiveIndex.store(mSubmodels.size() - 1, std::memory_order_release);
}

void FusedContainer::process(NAM_SAMPLE** input, NAM_SAMPLE** output, const int numFrames)
{
    mSubmodels[mActiveIndex.load(std::memory_order_acquire)].model->process(input, output, numFrames);
}

void FusedContainer::prewarm()
{
    mSubmodels[mActiveIndex.load(std::memory_order_acquire)].model->prewarm();
}

void FusedContainer::SetMaxBufferSize(const int maxBufferSize)
{
    ::nam::DSP::SetMaxBufferSize(maxBufferSize);
    mSubmodels[mActiveIndex.load(std::memory_order_acquire)].model->SetMaxBufferSize(maxBufferSize);
}

void FusedContainer::Reset(const double sampleRate, const int maxBufferSize)
{
    std::lock_guard<std::mutex> lock(mMutex);
    // As the NAM core's container: not through DSP::Reset(), which would prewarm the active
    // submodel before the submodel has these settings.
    mExternalSampleRate = sampleRate;
    mHaveExternalSampleRate = true;
    ::nam::DSP::SetMaxBufferSize(maxBufferSize);
    mSubmodels[mActiveIndex.load(std::memory_order_acquire)].model->Reset(sampleRate, maxBufferSize);
}

void FusedContainer::SetTimeScale(const int scale)
{
    std::lock_guard<std::mutex> lock(mMutex);
    mTimeScale = std::max(1, scale);

    for (auto& submodel : mSubmodels)
    {
        submodel.model->SetTimeScale(mTimeScale);
    }
}

void FusedContainer::SetSlimmableSize(const double value)
{
    std::size_t index = mSubmodels.size() - 1;

    for (std::size_t i = 0; i < mSubmodels.size(); ++i)
    {
        if (value < mSubmodels[i].maxValue)
        {
            index = i;
            break;
        }
    }

    if (index == mActiveIndex.load(std::memory_order_acquire))
    {
        return;
    }

    std::lock_guard<std::mutex> lock(mMutex);

    if (index == mActiveIndex.load(std::memory_order_acquire))
    {
        return;
    }

    // Ready the submodel before it goes on the audio path.
    const double sampleRate = mHaveExternalSampleRate ? mExternalSampleRate : mExpectedSampleRate;
    mSubmodels[index].model->SetTimeScale(mTimeScale);
    mSubmodels[index].model->Reset(sampleRate, GetMaxBufferSize());
    mActiveIndex.store(index, std::memory_order_release);
}

std::unique_ptr<::nam::DSP> FusedContainer::CloneForPhase() const
{
    return mSubmodels[mActiveIndex.load(std::memory_order_acquire)].model->CloneForPhase();
}
} // namespace guitarfx::fusedwavenet
