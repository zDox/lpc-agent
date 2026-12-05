#!/bin/sh
# Runs inside the build container (see Dockerfile).
set -e
cd /src/ffmpeg
export PKG_CONFIG_PATH=/opt/deps/lib/pkgconfig
./configure \
  --prefix=/out --arch=x86_64 --target-os=mingw32 --cross-prefix=x86_64-w64-mingw32- \
  --pkg-config=pkg-config --pkg-config-flags=--static \
  --extra-cflags="-I/opt/deps/include -Os" --extra-ldflags="-static -s" --cc=x86_64-w64-mingw32-clang --cxx=x86_64-w64-mingw32-clang++ \
  --disable-everything --disable-autodetect --disable-doc --disable-debug \
  --disable-ffplay --disable-ffprobe --disable-network --disable-shared --enable-static \
  --enable-small \
  --enable-d3d11va --enable-ffnvcodec --enable-nvenc --enable-amf --enable-mediafoundation \
  --enable-filter=ddagrab,gfxcapture,hwdownload,format,aresample,aformat,anull,null,scale,scale_d3d11,drawbox,fps \
  --enable-indev=lavfi \
  --enable-encoder=h264_nvenc,hevc_nvenc,h264_amf,hevc_amf,h264_mf,aac,rawvideo \
  --enable-decoder=pcm_s16le,pcm_f32le,aac,h264 \
  --enable-parser=h264,aac \
  --enable-demuxer=mpegts,mov,wav \
  --enable-muxer=mpegts,mp4,null,rawvideo \
  --enable-bsf=h264_mp4toannexb,aac_adtstoasc \
  --enable-protocol=file,pipe
make -j"$(nproc)"
make install
ls -la /out/bin
