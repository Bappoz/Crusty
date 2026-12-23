#include <stdio.h>
#include <stdlib.h>
int main(){char *s="hello"; int n=0; while(s[n]) n++; printf("%d %c\n",n,s[1]); return 0;}