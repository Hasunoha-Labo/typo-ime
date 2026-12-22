#ifndef TYPO_LEARNING_RESET_POSIX_H
#define TYPO_LEARNING_RESET_POSIX_H

#include <fcntl.h>

// Call the C open directly so the keyboard does not load Swift's Darwin overlay.
static inline int typo_open_reset_request(const char *path) {
    return open(path, O_RDONLY | O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC);
}

#endif
