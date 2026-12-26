// Windows has no fmemopen, which rpiboot uses to read files that it has in memory. This makes a
// temporary file, which Windows deletes when it's closed.
#include <stdio.h>
#include <windows.h>

static FILE *fmemopen(void *data, size_t size, const char *mode) {
    char folder[MAX_PATH], name[MAX_PATH];
    (void)mode;
    if (!GetTempPathA(sizeof folder, folder) || !GetTempFileNameA(folder, "rpi", 0, name))
        return NULL;
    FILE *file = fopen(name, "w+bTD");
    if (file && (fwrite(data, 1, size, file) != size || fseek(file, 0, SEEK_SET) != 0)) {
        fclose(file);
        return NULL;
    }
    return file;
}
