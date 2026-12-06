# Force portable x86-64 AVX2/FMA/F16C for Windows distribution builds instead of
# host-specific AVX-512 (which triggers STATUS_ILLEGAL_INSTRUCTION on Intel 12-14th Gen
# and older AMD CPUs when built on an AVX-512 host such as Ryzen 9000).
set(GGML_NATIVE OFF CACHE BOOL "Disable host-specific ISA for portable release builds" FORCE)
set(GGML_AVX ON CACHE BOOL "" FORCE)
set(GGML_AVX2 ON CACHE BOOL "" FORCE)
set(GGML_FMA ON CACHE BOOL "" FORCE)
set(GGML_F16C ON CACHE BOOL "" FORCE)
set(GGML_AVX512 OFF CACHE BOOL "" FORCE)
set(GGML_AVX512_VBMI OFF CACHE BOOL "" FORCE)
set(GGML_AVX512_VNNI OFF CACHE BOOL "" FORCE)
set(GGML_AVX512_BF16 OFF CACHE BOOL "" FORCE)
