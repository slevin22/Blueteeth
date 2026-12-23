// name_cut.h: names cut to a length, never inside a UTF-8 character.
#include "name_cut.h"
#include "test_harness.h"

int main(void)
{
    // Short enough: kept as it is, cut character at its end or not.
    CHECK(name_cut("", 0, 4) == 0);
    CHECK(name_cut("Pad", 3, 4) == 3);
    CHECK(name_cut("Pads", 4, 4) == 4);
    CHECK(name_cut("Pad\xC3", 4, 4) == 4);
    // Between characters.
    CHECK(name_cut("Padded", 6, 4) == 4);
    CHECK(name_cut("Pa\xC3\xA9s", 5, 4) == 4);
    // Inside one of two, three and four bytes.
    CHECK(name_cut("Pad\xC3\xA9", 5, 4) == 3);
    CHECK(name_cut("Pa\xE2\x82\xAC", 5, 4) == 2);
    CHECK(name_cut("P\xF0\x9F\x8E\xAE", 5, 4) == 1);
    CHECK(name_cut("P\xF0\x9F\x8E\xAE", 5, 2) == 1);
    // Not UTF-8 at all: nothing before the name is read.
    CHECK(name_cut("\x80\x80\x80\x80\x80", 5, 4) == 0);
    CHECK(name_cut("Pads", 4, 0) == 0);
    return test_harness_summary();
}
