FROM docker.io/mstorsjo/llvm-mingw:latest
RUN apt-get update && apt-get install -y --no-install-recommends nasm pkg-config curl xz-utils git make && rm -rf /var/lib/apt/lists/*
WORKDIR /src
ARG FFVER=8.1.4
RUN curl -fsSL https://ffmpeg.org/releases/ffmpeg-${FFVER}.tar.xz | tar xJ && mv ffmpeg-${FFVER} ffmpeg
# NVENC headers set the oldest NVIDIA driver that works (backward compatible, so stay old on purpose):
# 12.1 → driver 531 (2023); 13.1 needs 610, which GTX 900/1000 cards never get.
ARG NVHDR=n12.1.14.0
RUN git clone --depth 1 --branch ${NVHDR} https://github.com/FFmpeg/nv-codec-headers.git && make -C nv-codec-headers PREFIX=/opt/deps install
RUN git clone --depth 1 https://github.com/GPUOpen-LibrariesAndSDKs/AMF.git amf \
 && mkdir -p /opt/deps/include/AMF && cp -r amf/amf/public/include/* /opt/deps/include/AMF/
COPY patch-scale-d3d11.sh build.sh /src/
RUN cd ffmpeg && sh ../patch-scale-d3d11.sh
RUN sh /src/build.sh
