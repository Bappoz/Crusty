#include <stdio.h>
#include <stdlib.h>
long f(long n){if(n<2) return 1; return n*f(n-1);} int main(){printf("%ld\n",f(15)); return 0;}