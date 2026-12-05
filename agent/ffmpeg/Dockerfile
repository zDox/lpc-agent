FROM mstorsjo/llvm-mingw:latest
RUN apt-get update && apt-get install -y --no-install-recommends nasm pkg-config curl xz-utils git make && rm -rf /var/lib/apt/lists/*
WORKDIR /src
ARG FFVER=8.1.4
RUN curl -fsSL https://ffmpeg.org/releases/ffmpeg-${FFVER}.tar.xz | tar xJ && mv ffmpeg-${FFVER} ffmpeg
RUN git clone --depth 1 https://github.com/FFmpeg/nv-codec-headers.git && make -C nv-codec-headers PREFIX=/opt/deps install
RUN git clone --depth 1 https://github.com/GPUOpen-LibrariesAndSDKs/AMF.git amf \
 && mkdir -p /opt/deps/include/AMF && cp -r amf/amf/public/include/* /opt/deps/include/AMF/
COPY patch-scale-d3d11.sh build.sh /src/
RUN cd ffmpeg && sh ../patch-scale-d3d11.sh
RUN sh /src/build.sh
