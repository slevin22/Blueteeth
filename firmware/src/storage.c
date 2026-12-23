/*
 * The node's settings in flash. See storage.h.
 */

#include "storage.h"

#include <stddef.h>

#include "btstack_tlv.h"

static const btstack_tlv_t *storage_store(void **context)
{
    const btstack_tlv_t *store = NULL;
    *context                   = NULL;
    btstack_tlv_get_instance(&store, context);
    return store;
}

bool storage_ready(void)
{
    void *context;
    return storage_store(&context) != NULL;
}

int storage_get(uint32_t tag, void *out, uint32_t size)
{
    void                *context;
    const btstack_tlv_t *store = storage_store(&context);
    return store == NULL ? 0 : store->get_tag(context, tag, out, size);
}

bool storage_set(uint32_t tag, const void *data, uint32_t size)
{
    void                *context;
    const btstack_tlv_t *store = storage_store(&context);
    return store != NULL && store->store_tag(context, tag, data, size) == 0;
}

void storage_delete(uint32_t tag)
{
    void                *context;
    const btstack_tlv_t *store = storage_store(&context);
    if (store != NULL) {
        store->delete_tag(context, tag);
    }
}
