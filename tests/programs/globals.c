#include <stdio.h>
#include <stdlib.h>
int g=3; int inc(){g++; return g;} int main(){inc(); inc(); printf("%d\n",g); return 0;}