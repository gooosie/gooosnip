// Compiled against the header from the checksum-pinned upstream SDK.
#include <rapidocrlite/rapidocrlite.h>
#include <cstdio>
#include <cstddef>
int main() {
    std::printf("options.size=%zu\noptions.det_mean=%zu\noptions.rec_fast_mode=%zu\noptions.model_type=%zu\noptions.use_cls=%zu\noptions.cls_model=%zu\nimage.size=%zu\nimage.rgb=%zu\ntext.size=%zu\ntext.box=%zu\nresult.size=%zu\nresult.count=%zu\ncpu.size=%zu\ncpu.active_isa=%zu\nword.size=%zu\nword.box=%zu\nwords.size=%zu\n",
        sizeof(rpocr_options),offsetof(rpocr_options,det_mean),offsetof(rpocr_options,rec_fast_mode),
        offsetof(rpocr_options,model_type),offsetof(rpocr_options,use_cls),offsetof(rpocr_options,cls_model),
        sizeof(rpocr_image),offsetof(rpocr_image,rgb),sizeof(rpocr_text_box),offsetof(rpocr_text_box,box),
        sizeof(rpocr_result),offsetof(rpocr_result,count),sizeof(rpocr_cpu_info),offsetof(rpocr_cpu_info,active_isa),
        sizeof(rpocr_word),offsetof(rpocr_word,box),sizeof(rpocr_words));
}
