/* Only that both headers can come first and need nothing else. */
#ifdef RECORDER_FIRST
#include "ugv_record.h"
#include "ugv.h"
#else
#include "ugv.h"
#include "ugv_record.h"
#endif
/* A second time does nothing. */
#include "ugv.h"
#include "ugv_record.h"

int main(void)
{
    return (int)UGV_OK + (int)UGV_RECORD_OK;
}
