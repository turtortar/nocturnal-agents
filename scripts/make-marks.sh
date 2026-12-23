#!/bin/bash
# Draws the agents' logos (crates/app/assets/<name>.svg) as the small pictures inside the app. Run it after adding or
# changing one. Needs rsvg-convert and ffmpeg.
#   <name>-64.a8    64 x 64, one byte of opacity per pixel, with an empty rim of 2 pixels
#   colab-96.rgba   Colab's logo has colours: 96 x 96, four bytes per pixel
set -euo pipefail
cd "$(dirname "$0")/../crates/app/assets"
for svg in *.svg; do
    name=${svg%.svg}
    [ "$name" = colab-logo ] && continue
    rsvg-convert -w 60 -h 60 --page-width 64 --page-height 64 --left 2 --top 2 "$svg" | ffmpeg -v error -y -f png_pipe -i - -vf format=rgba,alphaextract -f rawvideo -pix_fmt gray "$name-64.a8"
done
rsvg-convert -w 96 -h 96 colab-logo.svg | ffmpeg -v error -y -f png_pipe -i - -f rawvideo -pix_fmt rgba colab-96.rgba
stat -c '%n: %s bytes' ./*-64.a8 colab-96.rgba
