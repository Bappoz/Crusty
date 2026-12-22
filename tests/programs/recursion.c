#include <stdio.h>
#include <stdlib.h>
int fib(int n){if(n<2) return n; return fib(n-1)+fib(n-2);} int main(){printf("%d\n",fib(20)); return 0;}