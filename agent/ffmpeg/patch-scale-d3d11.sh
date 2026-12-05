#!/bin/sh
# FFmpeg 8.1 scale_d3d11 as needed by the LPC agent (runs inside the build container):
# 1. The output pool is one texture array with RENDER_TARGET|VIDEO_ENCODER: AMD refuses to create it
#    (E_INVALIDARG), and the filter always writes slice 0 anyway. -> separate textures, like ddagrab.
# 2. The colour conversion is left to the driver's default. -> full-range RGB in, BT.709 limited out,
#    and the frames are tagged that way.
set -e
f=libavfilter/vf_scale_d3d11.c
sed -i \
  -e 's/frames_ctx->initial_pool_size = 10;/frames_ctx->initial_pool_size = 0;/' \
  -e '/if (ctx->extra_hw_frames > 0)/,+1d' \
  -e 's/BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_VIDEO_ENCODER;/BindFlags = D3D11_BIND_RENDER_TARGET;/' \
  -e 's|^    ///< Process the frame$|    D3D11_VIDEO_PROCESSOR_COLOR_SPACE cs_in = { .RGB_Range = 0 };\
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE cs_out = { .YCbCr_Matrix = 1, .Nominal_Range = 1 };\
    videoContext->lpVtbl->VideoProcessorSetStreamColorSpace(videoContext, s->processor, 0, \&cs_in);\
    videoContext->lpVtbl->VideoProcessorSetOutputColorSpace(videoContext, s->processor, \&cs_out);\
    ///< Process the frame|' \
  -e 's|^    out->format = AV_PIX_FMT_D3D11;|&\
    out->colorspace = AVCOL_SPC_BT709;\
    out->color_range = AVCOL_RANGE_MPEG;|' "$f"
# every edit must have hit
grep -q 'initial_pool_size = 0;' "$f"
grep -q 'BindFlags = D3D11_BIND_RENDER_TARGET;' "$f"
grep -q 'SetOutputColorSpace' "$f"
grep -q 'out->colorspace = AVCOL_SPC_BT709;' "$f"
! grep -q 'extra_hw_frames' "$f"
