#include <stdio.h>
#include <stdlib.h>
int len(char *s){int n=0; while(*s!=0){s++;n++;} return n;} int main(){printf("%d\n",len("compilador")); return 0;}