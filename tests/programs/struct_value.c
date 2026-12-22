#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <math.h>
#define SQ(x) ((x) * (x))
struct Small { int a; char b; };
struct Big { double v[4]; char name[8]; struct Small s; };
enum Color { RED, GREEN = 5, BLUE };
typedef unsigned char byte;
struct Big make(int seed) {
    struct Big b = {{1.5, 2.5}, "abc", {seed, 'x'}};
    b.v[3] = seed / 2.0;
    return b;
}
double total(struct Big b, struct Small s) {
    double t = 0;
    for (int i = 0; i < 4; i++) t += b.v[i];
    b.name[0] = 'Z';
    return t + s.a + b.s.a;
}
int next(void) { static int count = 10; return count++; }
int main(void) {
    struct Big b = make(7), c;
    c = b;
    c.s.a = 100;
    printf("%.2f %.2f %s %c\n", total(b, c.s), total(c, b.s), b.name, c.s.b);
    int first = next(), second = next();
    printf("%d %d %d %d\n", first, second, BLUE, SQ(first + 1));
    byte raw[4] = {250, 251, 252, 253};
    raw[0] += 10;
    float f = 0.1f;
    printf("%d %.10f %d\n", raw[0], f, f == 0.1);
    char *s = malloc(16);
    strcpy(s, "ola");
    strcat(s, " mundo");
    printf("%-12s|%5d|%05.1f|%x|%lu\n", s, (int)strlen(s), sqrt(2.0), 255, sizeof(struct Big));
    free(s);
    int grid[2][3] = {{1, 2, 3}, {4, 5, 6}};
    int *p = &grid[1][0];
    printf("%d %d %ld\n", p[-1], *(p + 2), &grid[1][2] - p);
    double nan = 0.0 / (first - 10);
    printf("%d %d %d\n", nan == nan, nan != nan, nan < 1.0);
    return strcmp("abc", b.name) == 0 ? 3 : 4;
}
