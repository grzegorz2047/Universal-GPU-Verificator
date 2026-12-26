#!/usr/bin/env bash
# Downloads VulkanMemoryAllocator and the Vulkan headers that it needs into target/vma, which
# git ignores. Files that are there already are only checked. Works in Git Bash on Windows, too.
set -euo pipefail

# v3.3.0 and v1.4.309. A commit names the exact contents.
vma=https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/VulkanMemoryAllocator/1d8f600fd424278486eade7ed3e877c99f0846b1/include
vulkan=https://raw.githubusercontent.com/KhronosGroup/Vulkan-Headers/952f776f6573aafbb62ea717d871cd1d6816c387/include

target=$(cd "$(dirname "$0")/../.." && pwd)/target/vma

# get URL FILE SHA256
get() {
  local file=$target/$2
  if [ ! -f "$file" ]; then
    mkdir -p "$(dirname "$file")"
    curl --proto '=https' --retry 5 -sSfL -o "$file.part" "$1/$2"
    mv "$file.part" "$file"
  fi
  # From stdin, as sha256sum changes names that contain a backslash.
  local sum
  sum=$(sha256sum < "$file" | cut -d ' ' -f 1)
  if [ "$sum" != "$3" ]; then
    echo "$file has the SHA-256 $sum, but $3 was expected. It is moved to $2.wrong." >&2
    mv "$file" "$file.wrong"
    exit 1
  fi
}

get $vma vk_mem_alloc.h 90ce12fc4a2466235a09ae02905dd0c13aee80c1bbf11b331ab61230c2ceb112
get $vulkan vulkan/vulkan.h c3c0635de74ae3dd38268d6a4cb767b36e07135e68fa6f64b777e2d4d2db7d1a
get $vulkan vulkan/vulkan_core.h 39f358bb99f7be5206524d119de4a5b5ab5c515c329c2857ff395d37e6387b4c
get $vulkan vulkan/vk_platform.h 2fa47dd60cd94eb6fd8d7615953878f5664eb57fdff3b1b9b856c1d8f1496737
video=vk_video/vulkan_video_codec
get $vulkan ${video}s_common.h 7afc98e84d3bea72e40a65161463abbd4be2ff1e1853eca3f8c331afb7329a8b
get $vulkan ${video}_h264std.h 05859b58e094a8dcc88cb3766a1fcbfd62bcaab20c93d2c3e5cec853628f277c
get $vulkan ${video}_h264std_encode.h c68a1fa4ebadd1b50992a61fb93310a6686d5ea932b91b850d3ad9bc8dec488e
get $vulkan ${video}_h264std_decode.h d2be01f84f773644a24b7634f49e63ff8c6f0e807119b1bf609176585031f93a
get $vulkan ${video}_h265std.h a5d0b2e7b47843db610d2769c7b0202c90cd7db82108b60fb2631d1c7976a395
get $vulkan ${video}_h265std_encode.h aa8c75beac0962abf752a5ec741a42b1a108ee28fb6b3abcdc995e57e20c6c14
get $vulkan ${video}_h265std_decode.h 944646ced5bf9f49b79144c18369f0b932900c375fd81c262a3c30e9c60de8c6
get $vulkan ${video}_av1std.h 76c408eb8dce6e1f068594eb3239e75a05e3395f2ce10fef512599bd916fe879
get $vulkan ${video}_av1std_encode.h 93ad363de123988cd7b27acc7930f7f93497bc2e5d74f8420ee8ba18e8746e0a
get $vulkan ${video}_av1std_decode.h 2b912389d39d6627ee8af01e052e9557d213b27c0b79a0e25f5366cfe1942f1a
echo "VulkanMemoryAllocator and the Vulkan headers are in $target"
