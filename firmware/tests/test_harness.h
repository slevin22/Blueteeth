/*
 * Minimal unit-test harness for firmware modules built on the host. Kept
 * dependency-free so the tests build with any host C compiler.
 */

#ifndef TEST_HARNESS_H
#define TEST_HARNESS_H

#include <stdio.h>
#include <string.h>

// =============================================================================
// State
// =============================================================================

static int test_harness_failures;
static int test_harness_checks;

// =============================================================================
// Assertions
// =============================================================================

#define CHECK(condition)                                                                           \
    do {                                                                                           \
        test_harness_checks++;                                                                     \
        if (!(condition)) {                                                                        \
            test_harness_failures++;                                                               \
            printf("  FAIL %s:%d: %s\n", __FILE__, __LINE__, #condition);                          \
        }                                                                                          \
    } while (0)

#define CHECK_STR(actual, expected)                                                                \
    do {                                                                                           \
        test_harness_checks++;                                                                     \
        if (strcmp((actual), (expected)) != 0) {                                                   \
            test_harness_failures++;                                                               \
            printf("  FAIL %s:%d:\n    got      \"%s\"\n    expected \"%s\"\n", __FILE__,          \
                   __LINE__, (actual), (expected));                                                \
        }                                                                                          \
    } while (0)

// =============================================================================
// Runner
// =============================================================================

#define RUN_TEST(test)                                                                             \
    do {                                                                                           \
        printf("%s\n", #test);                                                                     \
        test();                                                                                    \
    } while (0)

static int test_harness_summary(void)
{
    printf("%d checks, %d failed\n", test_harness_checks, test_harness_failures);
    return test_harness_failures == 0 ? 0 : 1;
}

#endif // TEST_HARNESS_H
