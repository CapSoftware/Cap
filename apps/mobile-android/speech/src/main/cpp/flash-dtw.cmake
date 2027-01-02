# whisper.cpp 1.9.6 only aligns tokens to the audio (DTW) with flash attention off, and that makes
# the encoder about twice as slow and needs 60 MB more. Only the alignment heads need the attention
# weights, so they are computed beside the fused kernel, and only in the alignment pass.
file(READ src/whisper.cpp source)
if(source MATCHES "cap-flash-dtw")
    return()
endif()

function(swap from to)
    string(FIND "${source}" "${from}" at)
    if(at EQUAL -1)
        message(FATAL_ERROR "whisper.cpp changed, flash-dtw.cmake no longer applies:\n${from}")
    endif()
    string(REPLACE "${from}" "${to}" source "${source}")
    set(source "${source}" PARENT_SCOPE)
endfunction()

swap("if (params.flash_attn && params.dtw_token_timestamps) {"
     "if (params.flash_attn && params.use_gpu && params.dtw_token_timestamps) { // cap-flash-dtw")

swap("                cur = ggml_flash_attn_ext(ctx0, Q, Kcross, Vcross, nullptr, KQscale, 0.0f, 0.0f);
"
"                if (wctx.params.dtw_token_timestamps && save_alignment_heads_QKs && wstate.aheads_masks.m[il] != nullptr) {
                    struct ggml_tensor * weights = ggml_soft_max_ext(ctx0, ggml_mul_mat(ctx0, Kcross, Q), nullptr, KQscale, 0.0f);
                    struct ggml_tensor * heads = ggml_reshape_2d(ctx0, weights, weights->ne[0] * weights->ne[1], weights->ne[2]);
                    heads = ggml_cont(ctx0, ggml_transpose(ctx0, heads));
                    heads = ggml_mul_mat(ctx0, wstate.aheads_masks.m[il], heads);
                    heads = ggml_cont(ctx0, ggml_transpose(ctx0, heads));
                    heads = ggml_reshape_3d(ctx0, heads, weights->ne[0], weights->ne[1], wstate.aheads_masks.m[il]->ne[1]);
                    aheads_cross_QKs = aheads_cross_QKs == NULL ? heads : ggml_concat(ctx0, aheads_cross_QKs, heads, 2);
                }

                cur = ggml_flash_attn_ext(ctx0, Q, Kcross, Vcross, nullptr, KQscale, 0.0f, 0.0f);
")

file(WRITE src/whisper.cpp "${source}")
