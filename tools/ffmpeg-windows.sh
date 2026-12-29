#!/bin/bash
# Маленький ffmpeg для Windows: только звук и только то, чем пользуется VSunu.
# ffmpeg-windows.sh <исходники ffmpeg> <исходники lame> <куда положить ffmpeg.exe>
set -euo pipefail
src=$(readlink -f "$1") lame=$(readlink -f "$2") out=$(readlink -f "$3") host=x86_64-w64-mingw32
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
# собирается копия: пути к исходникам остаются внутри программы
cp -r "$src" "$work/ffmpeg"; cp -r "$lame" "$work/lame-src"; src="$work/ffmpeg" lame="$work/lame-src"
mkdir -p "$work/lame/include/lame" "$work/lame/lib" "$work/obj"
cp "$lame/include/lame.h" "$work/lame/include/lame/"
cat > "$work/obj/config.h" <<'C'
#define STDC_HEADERS 1
#define HAVE_ERRNO_H 1
#define HAVE_FCNTL_H 1
#define HAVE_LIMITS_H 1
#define HAVE_STDINT_H 1
#define HAVE_STRCHR 1
#define HAVE_MEMCPY 1
#define PROTOTYPES 1
#define USE_FAST_LOG 1
#define TAKEHIRO_IEEE754_HACK 1
#define LAME_LIBRARY_BUILD 1
#define PACKAGE "lame"
#define VERSION "3.100"
typedef long double ieee854_float80_t;
typedef double ieee754_float64_t;
typedef float ieee754_float32_t;
C
for file in $(ls "$lame"/libmp3lame/*.c | grep -v mpglib_interface); do
  $host-gcc -O2 -w -std=gnu11 -DHAVE_CONFIG_H -I"$work/obj" -I"$lame/include" -I"$lame/libmp3lame" -I"$lame/mpglib" -c "$file" -o "$work/obj/$(basename "$file" .c).o" &
done; wait
$host-ar rcs "$work/lame/lib/libmp3lame.a" "$work"/obj/*.o
mkdir "$work/ff"; cd "$work/ff"
"$src/configure" --arch=x86_64 --target-os=mingw32 --cross-prefix=$host- --enable-cross-compile --pkg-config=false \
  --disable-everything --disable-autodetect --disable-doc --disable-network --disable-ffplay --disable-ffprobe --disable-avdevice --disable-swscale \
  --disable-x86asm --disable-debug --enable-small --enable-w32threads --enable-libmp3lame \
  --extra-cflags="-I$work/lame/include" --extra-ldflags="-L$work/lame/lib -static -static-libgcc" \
  --enable-protocol=file,pipe --enable-demuxer=mp3,wav,flac,ogg,mov,aac,w64,aiff --enable-muxer=mp3,wav,flac,pcm_s16le,pcm_f32le,null \
  --enable-decoder=mp3float,mp3,flac,vorbis,opus,aac,alac,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_f32le,pcm_f64le,pcm_u8,adpcm_ms,adpcm_ima_wav \
  --enable-encoder=flac,pcm_s16le,pcm_s24le,pcm_f32le,libmp3lame --enable-parser=mpegaudio,flac,vorbis,opus,aac \
  --enable-filter=aresample,aformat,anull,atrim,afade,volume,abuffer,abuffersink > configure.log || { tail -20 ffbuild/config.log; exit 1; }
make -j8 ffmpeg.exe > make.log 2>&1 || { grep -iE "error|undefined" make.log | head -20; exit 1; }
$host-strip ffmpeg.exe; cp ffmpeg.exe "$out/"; ls -la "$out/ffmpeg.exe"
