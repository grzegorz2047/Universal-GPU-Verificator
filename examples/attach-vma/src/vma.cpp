// Compiles VulkanMemoryAllocator. Nothing else is in this file.
#if defined(_MSC_VER)
// MSVC tells these when it generates code, which is after the end of the header. The first four
// are those that the allocator's own project switches off.
#pragma warning(disable : 4100 4127 4189 4324 4702)
#endif
#define VMA_IMPLEMENTATION
#include "vma.h"
