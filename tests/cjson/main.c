#include <stdio.h>
#include <stdlib.h>
#include "cJSON.h"

int main(void) {
    const char *text = "{\"name\": \"v\\u00e9cc\", \"tags\": [1, -2.5, 1e3, true, false, null, \"a\\nb\"], \"deep\": {\"x\": {\"y\": []}}}";
    cJSON *root = cJSON_Parse(text);
    if (!root)
        return 1;
    cJSON *tags = cJSON_GetObjectItem(root, "tags"), *item;
    double sum = 0;
    cJSON_ArrayForEach(item, tags) if (cJSON_IsNumber(item)) sum += item->valuedouble;
    printf("%d %.2f %s\n", cJSON_GetArraySize(tags), sum, cJSON_GetObjectItemCaseSensitive(root, "name")->valuestring);
    cJSON_AddStringToObject(root, "new", "quote \" and \\ slash");
    cJSON_DeleteItemFromArray(tags, 0);
    cJSON_ReplaceItemInObject(root, "deep", cJSON_CreateNumber(0.1));
    char *pretty = cJSON_Print(root), *flat = cJSON_PrintUnformatted(root);
    puts(pretty);
    puts(flat);
    cJSON *copy = cJSON_Duplicate(root, 1);
    printf("%d %d\n", cJSON_Compare(root, copy, 1), cJSON_Parse("[1, 2") == NULL);
    free(pretty);
    free(flat);
    cJSON_Delete(copy);
    cJSON_Delete(root);
    return 0;
}
